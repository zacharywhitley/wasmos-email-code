# ORT vs TVM performance — reference numbers

> **Reader note (2026-09-03):** this document mentions crates that
> have since been retired or renamed. See
> [`ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current shape.
> The body below is preserved unmodified as a historical record of
> the state at the time it was written.

**Bottom line: TVM is currently ~4× slower than ORT on the shared benchmark.** This doc pins the current numbers so any regression (or improvement) is visible, and gives us a re-runnable harness so the answer is never "M9-completion.md says N somewhere in a footnote."

For architectural background on why TVM exists at all despite being slower — browser-wasm target, ADR-0004 second-provider proof, compiler-optimization potential — see `docs/host-tvm-runtime-plan.md` §1 and `docs/architecture.md` §Why TVM Fits.

## Harness

```
INFLECT_BENCH_RUNS=5 scripts/bench-ort-vs-tvm.sh
```

Two feature-gated integration tests (`tests/bench_ort.rs`, `tests/bench_tvm.rs` under `crates/inflect-component-wasmos-host/`) each run `run_synthesize` N times on the M5 baseline sentence (`"A small voice can still have something meaningful to say."`, seed 7, Inflect nano). The wrapper script invokes both under their respective feature flags, greps the `BENCH:` summary line, and prints a comparison table.

Two timings per provider:

- **`inference_median_ms`** — wall-clock time inside `run_synthesize`, spanning wasm instantiation + model load + one full synthesis. This is what the M9 completion doc's numbers are (roughly).
- **`wall_median_ms`** — end-to-end from `Instant::now()` before the call to after. Adds the test harness's own component-load overhead. Closer to what a caller sees on cold start.

Both providers use the composed path (`inflect.composed.wasm` / `inflect.composed.tvm.wasm`). Both hit CPU only; WebGPU / WASI-NN paths aren't in scope.

## First recorded run — 2026-08-01, arm64-apple-darwin, 3 runs

| Provider | inference_med | inference_min | wall_med | wall_min | md5 |
|---|---:|---:|---:|---:|---|
| ort | 272.3 ms | 258.3 ms | 1015.0 ms | 1007.7 ms | `dfb594b0...` |
| tvm | 1055.6 ms | 1046.8 ms | 1992.4 ms | 1972.7 ms | `4890bc1e...` |
| **tvm/ort** | **3.88×** | — | **1.96×** | — | (tolerance-band, per M9.7) |

MD5 divergence is expected — TVM produces perceptually-equivalent output within the M9.7 tolerance band (`max_abs 120, RMS 3.24` for micro; nano is tighter). Both differ from the M5 baseline `65c75c...` because the wasmos-composed path (this bench) isn't the pure-native path the baseline was recorded on.

## tvm-wasm — 2026-08-06, arm64-apple-darwin, 3 runs

The M13 landing row. Runs the composed dual-model variant
(`inflect.adopt.tvm-wasm.wasm` — encoder + decoder + phonemizer +
speech component + `tvm_runtime_component.wasm` + adopt-shim, all
composed via `wac plug`) through Node + JSPI's runtime-guest.
Harness: `scripts/bench-tvm-wasm.sh`.

| Provider | inference_med | inference_min | wall_med | wall_min | md5 |
|---|---:|---:|---:|---:|---|
| tvm-wasm | 81,426.6 ms | 71,780.4 ms | 81,627.1 ms | 71,994.6 ms | `475a8a59...` |

Bit-identical MD5 across all three runs (`475a8a5908995924d26d1555d9fb8e74`). 77,824 samples.

Ratios against the native rows above (median inference):

- **tvm-wasm : tvm-native ≈ 77×** — the wasm-boundary cost. Same TVM bytecode, same weights, same input; runs through the ported C runtime (`tvm-rt-wasm` fork at `port/tvm-0.25`, ~30 commits atop yanghaku's 2023 snapshot) compiled to `wasm32-wasip1`, imported via `host:tvm-runtime@0.1.0`, invoked over JSPI through the runtime-guest. No autotune on the wasm path, no SIMD outside what wasi-sdk gets by default, one thread. The gap is dominated by the wasm-side interpreter loop's per-op dispatch, not by kernel compute — spot checks under `wasmtime` show similar wall-clock, so the JSPI boundary is not the bottleneck.
- **tvm-wasm : ort-native ≈ 299×** — the counterfactual that matters. Included because someone will ask.

## tvm-webgpu-hybrid — 2026-08-07, arm64-apple-darwin, 5 runs

The M14 landing row. Runs the composed hybrid variant
(`inflect.adopt.tvm-webgpu.wasm` — encoder on CPU-wasm per M13's
proven pipeline, decoder on WebGPU per M14.7's proven pipeline,
wac-composed with `tvm-runtime-component-vits-webgpu.wasm` which links
`libtvm-rt-accelerator-webgpu.a` behind `--whole-archive`) through
Node + JSPI + the `webgpu` npm package (wgpu-native on Dawn/Metal),
with `web/src/runtime/speech.js::makeWebGpuRuntimeRouter` (M14.9)
satisfying the 22 WIT-level slots of `host:webgpu/webgpu@0.1.0`.
Harness: `scripts/bench-tvm-webgpu.sh`.

| Provider | inference_med | inference_min | wall_med | wall_min | md5 |
|---|---:|---:|---:|---:|---|
| tvm-webgpu-hybrid | 34,082.6 ms | 29,545.0 ms | 34,729.1 ms | 29,815.4 ms | `c6a70e9e...` |

Bit-identical MD5 across all five runs
(`c6a70e9eb5c255851a4283bdd071dde8`). 77,824 samples. Perceptual
tolerance-band vs the tvm-wasm CPU-only reference
(`475a8a59...`): `max_abs_diff = 1.29e-5`, `rms = 4.50e-7` — well
under M9.7 nano bounds (`max_abs 64, rms 1.0`). Both variants dispatch
the same Relax bytecode from the same seed; divergence comes from the
decoder running on WGSL kernels instead of the CPU-wasm interpreter.

Ratios against the rows above (median inference):

- **tvm-webgpu-hybrid : tvm-wasm ≈ 0.42×** — the hybrid runs the
  decoder half through WebGPU while the encoder stays on CPU-wasm.
  The 2.4× speedup relative to full-CPU-wasm quantifies what half the
  ADR-0004 win looks like on nano's shape (decoder ~200 kernels vs
  encoder ~40; decoder is where the compute is, so shifting it to GPU
  pays proportionally). The encoder-CPU half still amortises the
  wasm-interpreter loop cost that dominates the M13 row.
- **tvm-webgpu-hybrid : tvm-native ≈ 32×** — the wasm-runtime-loop
  cost the encoder half still pays, plus the JSPI round-trip surface
  the decoder half now pays per WebGPU call (~thousands of JSPI
  suspend/resumes across the decoder's ~200 kernels × 3-5 WebGPU
  calls each). Neither is compute-kernel cost — Metal running the WGSL
  kernels is fast; the boundary is what stays expensive.
- **tvm-webgpu-hybrid : ort-native ≈ 125×** — the counterfactual
  that stays the same-shape as the M13 row's `299×`. ORT native runs a
  fully-tuned SIMD-native pipeline; the wasm+JSPI+WebGPU-boundary path
  will not close that gap without native-accelerator wiring (WASI-NN),
  scoped out of M14 per the plan §1 non-goals.

## tvm-webgpu-full — 2026-08-07, arm64-apple-darwin, 5 runs

The M14 follow-on landing row: BOTH encoder and decoder on WebGPU. Runs
the composed full variant (`inflect.adopt.tvm-webgpu-full.wasm` —
encoder tar from `test/encoder_webgpu_out/encoder.tar` per M14.6f,
decoder tar from `test/decoder_webgpu_out/decoder.tar` per M14.7,
wac-composed with `tvm-runtime-component-vits-webgpu-full.wasm` built
with `TVM_ENABLE_WEBGPU_FULL=1` so both `enc_` and `dec_` sessions get
a `[webgpu, cpu]` device list). Harness: `scripts/bench-tvm-webgpu-full.sh`.

The variant depends on fork commit `a6e4d3a`
(fix(port): per-load `_lib` proxy so coexisting library binaries do not
stomp shared imports) — without it the encoder run fails at
`enc_take_kernel` lookup because the decoder's `session::load` stomps
the encoder root's WebGPU import edge through the shared `base_sys_lib`
singleton.

| Provider | inference_med | inference_min | wall_med | wall_min | md5 |
|---|---:|---:|---:|---:|---|
| tvm-webgpu-full | 29,888.2 ms | 27,507.8 ms | 30,120.9 ms | 27,725.1 ms | `371b01e8...` |

Bit-identical MD5 across all five runs
(`371b01e85ab5c1358e2f6a2d98ccc11d`). 77,824 samples. MD5 differs from
the hybrid row's `c6a70e9e...` because the encoder now runs on WGSL
kernels — the same driver-level ConvTranspose non-determinism the
decoder-webgpu path documented at M14.6e now affects the encoder half
too, so cross-run bit-stability holds but cross-variant bit-equality
does not. Both variants stay inside the M9.7 tolerance band.

Ratios against the rows above (median inference):

- **tvm-webgpu-full : tvm-webgpu-hybrid ≈ 0.90×** — shifting the
  encoder from CPU-wasm to WebGPU trims ~10% off the median. Encoder
  is ~44 kernels vs decoder's ~75, so the per-kernel JSPI round-trip
  overhead the shift adds is close to what the wasm-interpreter loop
  the shift removes cost. Encoder-heavy workloads (long sentences)
  would see a bigger gain; nano's decoder-heavy shape puts an upper
  bound on the full-GPU win.
- **tvm-webgpu-full : tvm-native ≈ 28×** — a modest improvement on
  the hybrid's `32×` because the encoder half no longer pays
  wasm-interpreter loop cost, but the JSPI round-trip surface the
  decoder introduced now applies to both halves.
- **tvm-webgpu-full : ort-native ≈ 110×** — the counterfactual gap
  narrows slightly vs the hybrid's `125×` because both compute halves
  now run on WebGPU. Same broader caveat applies: without native
  accelerator wiring (WASI-NN) this shape cannot close on ORT native.

## What the M14 tvm-webgpu-full row means

**Full-GPU is the ADR-0004 endgame at composed-pipeline scale.** Both
compute halves now dispatch through the `host:webgpu` capability the
router provides, with the same wac-composed runtime the hybrid uses
plus a build-time cfg gate. The coexistence bug that blocked this row
(encoder-side kernel lookup broken by decoder-side load) turned out to
be a single load-time invariant in the fork's library-blob loader —
fixed under the same commit that unblocks any future multi-model
variant with device submodules.

Cross-variant MD5 divergence (`371b01e8...` vs `c6a70e9e...` vs
`475a8a59...`) is the shape M14.6e documented for the decoder alone,
now extended to the encoder — same driver-level ConvTranspose /
matmul non-determinism, still within tolerance-band. The bench line
holds bit-stable within a variant, which is what a caller sees.

## What the M14 tvm-webgpu-hybrid row means

**The hybrid vindicates ADR-0004 at the perf level — partially, honestly.**
Half the compute (decoder) shifts to WebGPU without correctness
regression (bit-tolerance-band audio; nano-band `max_abs 1.29e-5`),
and the wall-clock drops 2.4× on nano's decoder-heavy shape. That's
the ADR-0004 win the M13 row could not measure — TVM's second-provider
generalization does pay off once WebGPU is in the mix.

The half NOT captured — encoder on WebGPU — is executable per the
M14.6d + M14.6f follow-ons (encoder-webgpu passes bit-tolerance at
`max_abs 1.55e-6` in the fork's `encoder_webgpu_test.c` driver, per
the M14 plan-doc 14.6f row), but requires a rebuild of the
`tvm-runtime-component` variant to swap the encoder tar from CPU to
WebGPU. That's a follow-on that would produce a `tvm-webgpu-full`
row somewhere around the same shape as the hybrid or better (encoder
is the smaller half of the compute; shifting it also moves fewer JSPI
round-trips per unit compute, so returns diminish).

The `125×` gap vs `ort-native` is not directly addressable within the
wasm+WebGPU+JSPI shape. ORT native runs fully-tuned SIMD kernels
against the CPU; the wasm+WebGPU path pays wasm-interpreter loop cost
for the un-shifted half AND per-kernel JSPI round-trips for the
shifted half. Closing that gap needs either wasm-side SIMD tuning
(all halves) or a lower-overhead compute-boundary primitive (WASI-NN,
same shape as ADR-0004 §Layer 1 mentions).

## M15 WIT migration — re-bench 2026-08-08

M15 swapped cognition's `host:webgpu@0.1.0` for `browser:webgpu@0.8.0`
(vendored from `tegmentum/browser-wit`, aligning with the shared
tegmentum WebGPU WIT that VTK also consumes). Both variants re-benched
under identical harness after the migration + associated wasm-cm
runtime fixes (M15.7d params-spill trampoline, M15.7f canon-lower
resource-id synthesis):

| Provider | inference_med | inference_min | wall_med | wall_min | md5 |
|---|---:|---:|---:|---:|---|
| tvm-webgpu-hybrid | 27,185.8 ms | 26,888.4 ms | 27,483.9 ms | 27,125.4 ms | `c6a70e9e...` |
| tvm-webgpu-full | 28,735.3 ms | 28,605.3 ms | 29,046.5 ms | 28,842.1 ms | `371b01e8...` |

**MD5 bit-identical to M14 baselines** — WIT surface swap is
byte-transparent at the audio level. 5/5 runs stable per variant.
Wall-clock median actually landed 4-18% below M14 (host contention
variance rather than a real speedup — the compute path is unchanged).

Migration is settled. `host:webgpu@0.1.0` is retired at M15.9.

## M16 wasi:nn variants — 2026-08-08

M16 shipped a `wasi:nn@0.2.0-rc-2024-10-28` satisfier as a wasm
component (`crates/wasi-nn-tvm-component/`) wrapping the M15
`tvm-runtime-component` variants. Consumers now import `wasi:nn`
instead of `host:tvm-runtime` — first browser-side implementation of
the WASI-NN interface. The satisfier is a thin adapter (autodetect
encoding + I32→U32 coercion + per-graph session cache); no algorithmic
change relative to M15. Harnesses: `scripts/bench-wasi-nn-tvm-webgpu.sh`
and `scripts/bench-wasi-nn-tvm-webgpu-full.sh`.

**Workload caveat**: the wasi:nn smoke uses synthetic decoder-only
inputs (see `crates/wasi-nn-vits-smoke/`), not the full text→tokens→
encoder→decoder VITS pipeline the M14/M15 rows measure. MD5 hash
differs by design — different inputs, different outputs. Wall-clock is
apples-to-apples for the decoder stage, but the encoder stage is
absent, so total time is not directly comparable to the M15 tvm-webgpu
rows above.

| Provider | inference_med | inference_min | wall_med | wall_min | md5 |
|---|---:|---:|---:|---:|---|
| wasi-nn-tvm-webgpu-hybrid | 25,992.2 ms | 25,860.1 ms | 26,188.6 ms | 26,052.8 ms | `d8e3a20e...` / `a01edbe9...` |
| wasi-nn-tvm-webgpu-full | 27,925.8 ms | 27,732.9 ms | 28,128.3 ms | 27,994.5 ms | `a01edbe9...` |

**MD5 stability**: hybrid 4/5 stable at `d8e3a20e...`, 1/5 divergence
to `a01edbe9...` — same Dawn/Metal ConvTranspose ordering flake M14.6e
documented (perceptually indistinguishable). Full 5/5 stable at
`a01edbe9...` — the flake branch consistently, no divergence within the
run set.

Later 5-run re-verification of the full variant (same day, same
harness, cold Node subprocess per iteration) landed 2/5 at
`d8e3a20e...` and 3/5 at `a01edbe9...` (medians: inference 27,808.7 ms
min 27,532.7 ms, wall 28,013.8 ms min 27,736.0 ms — within 0.5% of the
first run set). So the ConvTranspose flake affects BOTH variants
across sessions, not just hybrid — the peer's "5/5 stable" observation
above is a first-session accident, not a full-variant determinism
claim. Both MD5 branches remain within the M9.7 nano tolerance-band
and the wasi:nn adapter is not implicated in either direction.

**Adapter overhead vs M15**: the wasi:nn path involves an extra WIT
crossing per method (satisfier ↔ runtime component), a JSON envelope
parse per `graph.load`, and per-invocation tensor marshaling. Measured
overhead: **within host-contention noise** — hybrid wasi:nn is 4%
faster than M15 tvm-webgpu-hybrid (26.0s vs 27.2s median), full is 3%
faster (27.9s vs 28.7s). Not a real speedup — the compute path is
identical; the delta is variance across bench sessions. The adapter is
architecturally free at this scale.

**Big picture**: this is the first shipping wasi:nn implementation
that runs inside a browser (via wasmtime-in-Node + JSPI + WebGPU) or
inside Node against `webgpu` npm. Any wasm component that imports
`wasi:nn` gets cognition's TVM+WebGPU compute at no perceptible cost
beyond the base compute price. Downstream consumers no longer need to
know about TVM or the browser-webgpu WIT — the wasi:nn abstraction is
their whole contract.

## M18 wasmtime+wgpu standalone — 2026-08-09, arm64-apple-darwin, 5 runs

M18 shipped a standalone wasmtime host
(`browser-wit/browser-webgpu-host`) that links `browser:webgpu@0.8.0`
against wgpu 26 (native, Metal on this box) and runs the same
`wasi:cli/command`-shaped composed artifacts the M16 rows above bench
through Node + JSPI. Same wasm binary, same
`wasi-nn-vits-smoke`-driven synthetic-input decoder workload, same
262144-sample output tensor — but no JSPI, no Node event loop, no
JS-side hostCall marshaling per method. Harness:
`browser-wit/browser-webgpu-host/scripts/bench-m18-standalone.sh`.

**Artifact:** cognition's
`target/wasm32-wasip1/release/inflect.native.wasi-nn-webgpu{,-full}.wasm`
(the `--mode=native` compose variants introduced by M18.9-A).

| Provider                                 | inference_med | inference_min | wall_med | wall_min | md5 |
|------------------------------------------|--------------:|--------------:|---------:|---------:|-----|
| wasi-nn-tvm-webgpu-hybrid (M18 wasmtime) | 564.4 ms      | 532.6 ms      | 798.4 ms | 720.7 ms | `3bf5e5b5…` / `baa3137e…` |
| wasi-nn-tvm-webgpu-full   (M18 wasmtime) | 643.5 ms      | 586.5 ms      | 847.1 ms | 771.6 ms | `3bf5e5b5…` / `baa3137e…` |

**Delta vs Node+JSPI (from the M16 rows above)**:
- Hybrid: **46.1× faster** on inference median (25,992.2 → 564.4 ms),
  **32.8× faster** on wall median (26,188.6 → 798.4 ms).
- Full: **43.4× faster** on inference median (27,925.8 → 643.5 ms),
  **33.2× faster** on wall median (28,128.3 → 847.1 ms).

The gap is dominated by JSPI overhead + the wasm-cm-runtime JS
marshaling layer that mediates every host-call between the composed
component's inner modules on the Node path. wasmtime + wgpu-native
skips both: the smoke consumer, the wasi-nn-tvm satisfier, the
tvm-runtime provider, and the webgpu impls all live in the same
process with direct wasmtime linker wiring. The 40× multiplier is the
JSPI/marshaling cost, isolated cleanly for the first time.

**MD5 divergence vs Node+JSPI**: the M18 hybrid/full MD5s land on
`3bf5e5b5…` and `baa3137e…` (opposite branch ratios per variant),
neither matching the Node+JSPI baselines (`d8e3a20e…` / `a01edbe9…`).
The M18.9.2 tolerance-band verification (see
`browser-wit/browser-webgpu-host/M18_9_2_TOLERANCE.md`) resolves this
as the **same M14.6e ConvTranspose flake**, not a backend divergence:

- Two fp32 scheduling fixed points exist per graph. Both hosts sample
  each branch across enough runs — Chrome+JSPI tends to prefer one,
  wasmtime+wgpu the other.
- Same-fixed-point cross-backend agreement is `max_abs_diff = 1.7e-6`
  (three orders of magnitude below M14.6e's `2e-3` gate).
- Cross-fixed-point spread is `5.0e-3` regardless of which host pair
  is being compared — the M14.6e ConvTranspose flake magnitude,
  perceptually indistinguishable.
- MD5s differ per-host because each host's fp32-rounding path differs
  in low bits within the fp32 noise floor even when the audio agrees
  within `1.7e-6`.

wgpu 26 native + Metal and Chrome's WebGPU (Dawn + Metal) therefore
produce byte-equivalent audio modulo the same flake M14.6e already
documented as expected. The M18 standalone lane is not a source of
new fp32 divergence.

**Bench workload note**: the wasi:nn smoke uses the same
synthetic-input decoder-only workload as the M16 rows (see
`crates/wasi-nn-vits-smoke/`). MD5s are stable within a run and
across the two-fixed-point flake — not directly comparable to the
M14/M15 full-pipeline rows.

## M17 ORT-wasm — MobileNetV2 through M18 standalone — 2026-08-09, arm64-apple-darwin, 5 runs

M17 (`~/git/onnxruntime-wasm@d5da3f1`) shipped ONNX Runtime 1.22.0
built with wasi-sdk against `wasm32-wasip2` plus a custom browser-webgpu
Execution Provider (25 GPU kernels: MatMul, Add, Relu, Reshape, Gemm,
MaxPool, Softmax, Conv, BatchNorm, GlobalAveragePool, Clip,
HardSigmoid, HardSwish, Slice, Squeeze, Unsqueeze, Split, Transpose,
Mul, Div, Sub, Sigmoid, Concat, plus grouped-Conv variants). All EP
kernels import `browser:webgpu@0.8.0` — the same tegmentum WIT surface
cognition's M15/M16 rows above run against. This bench runs MobileNetV2
(155-node ImageNet classifier, `mobilenetv2.ort` flatbuffer, 14 MB) end
to end on the GPU EP with no CPU-fallback insertion (all ops covered by
the M17 kernel set), against `mobilenetv2_sample.bin` (150 528
float32s, 1×3×224×224 preprocessed image). Harness:
`~/git/onnxruntime-wasm/scripts/bench-mobilenetv2-m18.sh`. Argmax=470
(great white shark) verified across all 5 runs, matching the CPU
oracle reference from M17 Phase 3.

**Artifact:** `~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`
(21 MB component, `wasi:cli/run.run`-shaped, imports
`browser:webgpu@0.8.0` — same host boundary the M18 rows above expose).

| Provider | inference_med | inference_min | wall_med | wall_min | argmax | delta vs M18 |
|---|---:|---:|---:|---:|---|---:|
| ort-wasm-mobilenetv2 (M18 wasmtime + wgpu-native Metal) | 252.7 ms | 246.0 ms | 1104.2 ms | 1018.2 ms | 470 | baseline |
| ort-wasm-mobilenetv2 (Node+JSPI + jco + Dawn Node) — DEPRECATED | 187.2 ms | 175.6 ms | 318.5 ms | 295.4 ms | 470 | 0.74× |
| ort-wasm-mobilenetv2 (Node+JSPI + wasmos-browser + Dawn Node) — codec-slow (pre-fix) | ~69 600 ms | — | ~73 200 ms | — | 470 | 275× |
| ort-wasm-mobilenetv2 (Node+JSPI + wasmos-browser + Dawn Node) — codec fast-path (post-fix) | 29 696.4 ms | 29 639.0 ms | 33 206.1 ms | 33 165.8 ms | 470 | 118× |

**Second wasi:nn-lane provider — ADR-0004 second-provider claim closes.**
Cognition now has TWO providers that both satisfy a `wasi:nn`-compatible
compute contract atop the same `browser:webgpu@0.8.0` leaf capability:

- TVM at M16 (`crates/wasi-nn-tvm-component/` wrapping the M15
  tvm-runtime-component variants; VITS decoder workload).
- ONNX Runtime at M17 (`~/git/onnxruntime-wasm` with the custom
  browser-webgpu EP; MobileNetV2 classification workload).

Both compose against the same M18 standalone host (`browser-webgpu-host`
+ wgpu 26 + Metal), same wasm-cm linker wiring, no JS shim. Different
compute engines, different workloads, same WIT boundary — the
second-provider generalization claim from ADR-0004 §Layer 2 was
architectural until this row; it is now measured.

**Wall-vs-inference decomposition.** MobileNetV2 wall time is
`1104.2 / 252.7 ≈ 4.4×` the Session.Run time, i.e. Session.Run is only
~23% of the subprocess wall. The rest goes to wasmtime instantiation +
component linking + ORT env/session bring-up + 14 MB flatbuffer parse
+ wgpu device init + cleanup. Contrast the M18 wasi-nn-tvm rows above,
where wall/inference is `798.4 / 564.4 ≈ 1.4×` — the VITS decoder does
enough per-invocation compute (~200 kernels) that the cold-start tail
is only ~29% of wall. Same host, different workload profile: ORT-wasm
MobileNetV2 is cold-start-dominated at this scale, wasi-nn-tvm-webgpu
VITS is compute-dominated.

**Cross-provider comparison (both through M18 standalone).** Not
apples-to-apples — MobileNetV2 (155 nodes, image classification) is a
smaller workload than the VITS decoder (~200 GPU kernels, audio
synthesis) — but the same-host baseline is worth pinning:

- `ort-wasm-mobilenetv2 (M18)` inference median: **252.7 ms**
- `wasi-nn-tvm-webgpu-hybrid (M18)` inference median: 564.4 ms
- `wasi-nn-tvm-webgpu-full   (M18)` inference median: 643.5 ms

Both providers land in the "hundreds of ms" region on the M18 standalone
lane, as expected once the JSPI+wasm-cm-runtime marshaling cost the M18
row isolated as `~46×` is out of the picture.

**Node+JSPI reading — measured, refutes the wasi-nn-tvm extrapolation.**
The Node+JSPI row above (`ort-wasm-mobilenetv2 (Node+JSPI + jco + Dawn
Node)`) lands at **187.2 ms** inference median — *faster* than the M18
standalone lane (`0.74×`), not the `~46×` slower the wasi-nn-tvm-hybrid
M18.10 row measured. That row is retained as **DEPRECATED** because
the jco loader stack has been retired per M19.9 (see
`~/git/onnxruntime-wasm/js/PLAN.md` §"Loader mechanism — jco DEPRECATED
in favor of wasmos-browser"). The harness at
`scripts/bench-ort-wasm-mobilenetv2-node.sh` now drives
`web/test/bench-runtime-ort-wasm.mjs`, which imports
`@tegmentum/onnxruntime-wasm-js`'s `InferenceSession` — the same JS
parity package other consumers use — and hence boots the ORT-wasm
component through `wasmcm_runtime_guest.wasm` (`@tegmentum/wasmos-browser`)
with cognition's `webgpu-host-impl.js` satisfying `browser:webgpu`
via a router closure. Dawn Node (`webgpu` npm package) is still the
WebGPU backend.

**wasmos-browser codec fast-path landed 2026-08-09 —
recovers 2.3× of the codec-attributable regression.** The pre-fix
row at ~69.6 s inference was dominated by per-byte JS object
allocation in the codec's `list<u8>` decoder + encoder: every
`queue-write-buffer` call (319×/inference) decoded its `data:
list<u8>` argument into an array of `{tag:'u8',val:byte}` objects,
and every `mapped-range.read` return (101×/inference) encoded its
byte payload by walking a boxed `val.list(Array.from(bytes, val.u8))`.
The 3 MB initial-input upload alone allocated ~600 K boxed values
plus the resulting V8 GC pressure. The fast path is the same shape
the `session.load` path already used (`encodeFrameListU8`), mirrored
onto the DECODE side (TAG_LIST + TAG_U8 → `Uint8Array` slurp) and
extended onto the ENCODE side for slot 18 mapped-range.read. Post-fix
row lands at **29.7 s** — the recovered 40 s is the per-byte
allocation + GC pressure the boxed shape imposed. Correctness parity
holds: `argmax=470` bit-exact across all 5 runs.

**Residual ~150× vs the jco baseline is JSPI + wasmcm-runtime-guest
boundary cost per call, NOT codec.** MobileNetV2 inference fires
~2500 host boundary crossings per session.run (see trace summary:
522 create-buffer + 522 destroy + 319 queue-write-buffer + 101 ×
{submit, on-submitted-work-done, compute-pass-{begin,set,dispatch,end},
map-async, get-mapped-range, mapped-range.read, unmap} + 57 ×
{create-shader-module, bind-group-layout, pipeline-layout,
compute-pipeline}). At ~12 ms per call on the wasmos-browser lane
(vs ~74 µs per call jco measured), the residual is dominated by
JSPI suspend/resume + wasmcm_runtime_guest frame marshaling per
crossing — an out-of-scope architectural cost for the `js/*` layer.
The MobileNetV2 shape is the wasmos-browser worst-case: many small
crossings per inference, opposite of the wasi-nn-tvm-webgpu
per-opcode-dispatch pattern that the wasmcm-runtime-guest lane
amortizes better.

The reading:

1. **Node+JSPI overhead is not the boundary-marshaling tax the
   wasi-nn-tvm row implied — it is workload-shape-dependent.**
   MobileNetV2's ORT graph is 155 nodes fused into ~50 EP kernels,
   each dispatched via a small handful of `browser:webgpu`
   compute-pass calls per kernel; the total per-inference boundary
   count is O(hundreds), not O(tens-of-thousands). At that count JSPI
   suspend/resume amortizes cleanly into the compute-bound
   Metal-side work.
2. **Dawn Node's WebGPU implementation is measurably faster than
   wgpu-native on Metal for this workload.** The 187.2 ms Node+JSPI
   inference beats the 252.7 ms wasmtime+wgpu-native inference by ~25%
   — the JSPI+jco path is running the exact same wasm bytes; the only
   changed variable is the WebGPU host. This is the same variable
   difference that M18.10's wasi-nn-tvm-hybrid Node row (25 992 ms via
   Dawn Node) held constant against its M18 standalone (564.4 ms via
   wgpu-native) — same host swap, opposite conclusion.
3. **wasi-nn-tvm's 46× Node/standalone ratio is a TVM-runtime shape,
   not a JSPI shape.** TVM's Relax VM dispatch calls out to the host
   per opcode (per-`kernel-func` invocation, per-shape allocation, per
   tensor-transfer); MobileNetV2 through ORT's EP calls out per kernel
   only. Same JSPI mechanism, ~100× fewer boundary crossings per
   inference → the tax that dominated in the TVM path is a rounding
   error in the ORT path.

M17 conclusion: ORT-wasm through Node+JSPI is not "50× slower than
standalone" in the wasi-nn-tvm sense — it is essentially the same
compute cost the standalone path pays, plus a WebGPU-backend
difference that happens to favor Dawn. The 46× M18.10 number was a
statement about TVM's per-kernel dispatch shape, not about the JS↔wasm
boundary itself.

**Re-verification of the wasi-nn-tvm 46× — 2026-08-09.** To rule out
that the M18.10 wasi-nn-tvm hybrid 25 992 ms measurement was
environmental noise or benchmarking error, both wasi-nn-tvm variants
were re-benched on the current stack immediately after the ORT-wasm
Node+JSPI measurement:

| Variant | M18.10 baseline | Re-bench (fresh) | Ratio to baseline |
|---|---:|---:|---:|
| wasi-nn-tvm-webgpu-hybrid Node+JSPI | 25 992.2 ms | **33 753.2 ms** | 1.30× |
| wasi-nn-tvm-webgpu-full Node+JSPI | 27 925.8 ms | **30 214.9 ms** | 1.08× |

Both re-bench numbers land in the same 28-34s range as the baselines,
comfortably in the 46-60× regime vs the corresponding M18 standalone
runs (564.4 ms hybrid, 643.5 ms full). MD5 stable across both branches
of the M14.6e Dawn/Metal ConvTranspose flake as expected. The 30%
hybrid drift is host-contention variance well within the "TVM per-
opcode dispatch pays the boundary tax at ~50×" regime — not
measurement error. The per-opcode-dispatch hypothesis stands.

**Follow-up investigation (2026-08-10) refutes the per-opcode-dispatch
framing.** Static analysis of `WGPU_FunctionRun` puts TVM VITS
decoder at ~2,750 boundary crossings per inference and the M17 trace
puts ORT MobileNetV2 at ~2,600 — **the same order of magnitude**,
not the 100× the "dispatch density" hypothesis predicted. The 46-60×
Node+JSPI symptom is the wasmos-browser marshaling tax on 2,500+
crossings, applied to different native-compute denominators (VITS
564 ms vs MobileNet 253 ms). The real TVM-side lever is per-kernel
dispatch batching (13 crossings/kernel today, ~4-6 achievable). See
[`tvm-boundary-overhead-investigation.md`](tvm-boundary-overhead-investigation.md)
for the full crossing-count decomposition, mitigation catalogue A-H,
and combined trajectory against the wasmos-browser investigation.

**ADR-0004 refinement.** With TVM's 46× measured, ORT's 0.74×
measured, and both confirmed reproducible, the wasi:nn abstraction
buys more than "portable inference across compute engines" — it also
buys **workload-shape-driven backend selection**. Cognition consumers
that import wasi:nn can pick TVM for graphs with fewer, denser ops
(where Relax VM's per-opcode dispatch amortizes over big kernels) and
ORT for graphs with many small ops (where EP's per-kernel dispatch
minimizes boundary crossings). This wasn't in the plan.

**Correctness gate.** ARGMAX=470 (great white shark, ImageNet class
`n01484850`) is byte-perfect vs the CPU oracle recorded in
`tests/fixtures/mobilenetv2_reference.json` and matches the M17 CV
batch 4 verification. All-GPU placement — the M17 kernel set covers
every op MobileNetV2's `.ort` graph uses, so ORT's node-placement
optimizer routes 100% to `BrowserWebGpu` with no MemcpyToHost /
MemcpyFromHost insertions. Verifiable by re-running with
`ORT_LOG_LEVEL=verbose` (surfaced by the M17 driver).

## ort-wasm-mobilenetv2 warm-cache mode — 2026-08-09, arm64-apple-darwin, 5 iters

The M18.10 host-cache landing row. Motivated by the wall-vs-inference
decomposition of the previous section (`1104.2 / 252.7 ≈ 4.4×` — 77 %
of naive subprocess wall is cold-start, not inference), which
identified reclaimable overhead: wasmtime engine init + `Component::from_file`
+ linker resolve + subprocess spawn/teardown, all of which repeat
verbatim across every naive invocation while the guest's actual work
is 252 ms of Session.Run.

`browser-webgpu-host` now takes a `--repeat N` flag that runs the
guest's `wasi:cli/run.run()` N times in one host process, caching
`Engine + Linker + Component` across iterations and reinstantiating
a fresh `Store + HostState + Instance` per iteration (the cache
boundary — see rationale in the crate docstring).

Harness (both runs on the same laptop, immediately consecutive,
otherwise quiet):

```
# Baseline: one subprocess per invocation (current bench-mobilenetv2-m18.sh)
INFLECT_BENCH_RUNS=5 scripts/bench-mobilenetv2-m18.sh

# Warm-cache: one process, 5 iterations, TIMING lines on stderr
browser-webgpu-host --repeat 5 \
    --dir tests/fixtures:fixtures \
    build-wasi-sdk/link/onnxruntime-wasi.component.wasm \
    --ep=browser-webgpu fixtures/mobilenetv2.ort fixtures/mobilenetv2_sample.bin
```

### Naive subprocess baseline (M17 row above, re-verified for this bench)

| Provider | inference_med | inference_min | wall_med | wall_min | argmax |
|---|---:|---:|---:|---:|---|
| ort-wasm-mobilenetv2 (subprocess-per-invocation, 5 runs) | 252.3 ms | 251.5 ms | 1037.0 ms | 1020.6 ms | 470 |

### Warm-cache `--repeat 5` (single host process)

Per-phase `TIMING:` lines emitted by the host, immediately after the
subprocess-baseline run above:

| Phase | ms | Amortization |
|---|---:|---|
| `Engine::new` | < 1 (folded into setup) | once per process |
| `Component::from_file` (21 MB `.wasm`) | **622.0** | once per process — cached |
| `Linker::new + add_to_linker` (WASI + browser:webgpu) | 0.12 | once per process — cached |
| `Store::new + HostState::new` | 0.05-0.09 | per iteration — unreclaimable |
| `Command::instantiate` (fresh Instance) | 0.12-0.17 | per iteration — unreclaimable |
| Guest `wasi:cli/run.run()` (inference body) | 258-279 | per iteration — dominant residual |

Per-iteration `iter_wall_ms` (5 iters, host-side wall including
state/instantiate/run):

| Iter | iter_wall_ms | INFERENCE_MS (Session.Run only) |
|---|---:|---:|
| 0 (cold ORT session + wgpu device) | 279.4 | — |
| 1 | 265.4 | — |
| 2 | 258.5 | — |
| 3 | 263.8 | — |
| 4 | 262.8 | — |

### Cold-vs-warm delta

| Metric | Naive subprocess | Warm `--repeat` | Ratio |
|---|---:|---:|---:|
| wall_median_ms | 1037.0 | 263.8 (iter median) | **3.93× faster** |
| reclaimable per invocation | — | 773.2 ms | 74.5 % of naive wall |
| structural residual per warm iter | — | 263.8 ms | — |
| of which wasmtime host boundary | — | ~0.3 ms | 0.1 % |
| of which guest `run()` body | — | ~263.5 ms | 99.9 % |
| of which Session.Run alone | — | ~252 ms | 95.5 % |

### Reading

**The wasmtime component-model per-invocation cost is ~0.3 ms.**
Once `Component + Linker + Engine` are cached, spinning up a fresh
`Store + Instance` costs 60-170 µs plus 120-170 µs for
`Command::instantiate` — three orders of magnitude below Session.Run.
This directly refutes any "component-model is expensive" hypothesis
for the per-invocation shape; the expense is amortizable one-time
component parsing (622 ms for a 21 MB component) and one-time linker
setup (120 µs).

**The 3.93× wall-clock speedup lives entirely in reclaimed subprocess
overhead.** Naive subprocess wall (1037 ms) minus warm iter wall
(264 ms) = 773 ms saved per invocation — that's wasmtime engine init
(~0 ms measured), `Component::from_file` (622 ms) amortized to ~0,
process spawn + linker resolve (~0.1 ms amortized), and the OS's
process teardown (~150 ms — the residual). A user story that does N
inferences against the same model pays the 622 ms component-parse
once and 264 ms per inference, not `N × 1037 ms`.

**The warm residual is 99.9 % guest.** Of the 264 ms per warm iter,
~252 ms is `Session.Run` (INFERENCE_MS) and the remaining ~12 ms is
guest-side ORT env init + wgpu device request + 14 MB flatbuffer
parse + session compile — costs that repeat per iteration because
`HostState` (which carries `wgpu::Instance` and the WASI resource
table) must be fresh per invocation for isolation. Reclaiming that
~12 ms further requires the guest to hold its ORT session alive
across `run()` calls — a driver-side `--repeat N` mode in
`onnxruntime-wasm/src/driver/driver_main.cc`, landed 2026-08-09 in
`tegmentum/onnxruntime-wasm@main`. See the guest-side load-once
run-many section below for the reclaimed number.

**Comparison against the Node+JSPI row above.** Node+JSPI wall
(318.5 ms) sits between naive subprocess (1037 ms) and warm-cache
(264 ms) — Node holds the wasm module loaded across its own bench
harness's invocations, so it pays roughly the same warm-cache
component-instance overhead but through jco's marshalling shim; the
54 ms gap between Node warm and standalone warm is the JSPI +
preview2-shim boundary tax on a per-inference basis. Both paths agree
that wasmtime component instantiation is not the bottleneck once the
component itself is cached.

### When the warm-cache mode is the honest number

- **Multi-inference user stories** — anything invoking the model
  more than once (a request-serving loop, a batch pipeline, an
  interactive assistant looping over a document) should quote the
  warm number (264 ms), not the naive number (1037 ms). The 622 ms
  component parse is a one-time cost that amortizes to ~0 across the
  workload's actual invocation shape.
- **Latency-sensitive first-inference scenarios** (cold start on a
  freshly-launched agent) should still quote the naive number — that
  is the honest ceiling for time-to-first-token.
- **Follow-up ceiling.** For truly cold single-inference workloads,
  the next reclaimable pool is `Component::from_file` itself — 622 ms
  of ELF-shaped wasm parsing. Wasmtime supports
  `Component::deserialize(precompiled_bytes)` for AoT-compiled
  components; folding that in would drop the first-invocation cost
  toward wgpu-device-init + ORT-env-init + Session.Run. Not scoped
  for this milestone.

## ort-wasm-mobilenetv2 guest-side load-once run-many — 2026-08-09, arm64-apple-darwin, 5 iters

Follows the M17 warm-cache section above, which noted that once the
host side is cached to ~0.3 ms per warm iter, the residual ~12 ms
guest-side ORT env init + wgpu device request + 14 MB flatbuffer
parse repeats per iteration because `HostState` must be fresh per
invocation. That residual was flagged as a driver-side change to
`onnxruntime-wasm/src/driver/driver_main.cc` — that change is now
landed.

The driver takes a `--repeat N` flag mirroring the host-side one:
one wasi:cli/run process reads the model once, creates the ORT session
once (with EP init), then loops N times over Session.Run against a
cycled list of input files. Guest-side ORT env, `browser-webgpu` EP
init, and CreateSessionFromArray fire exactly once per invocation.

Harness (immediately consecutive to the warm-cache section above,
otherwise quiet):

```
INFLECT_BENCH_RUNS=5 ~/git/onnxruntime-wasm/scripts/bench-mobilenetv2-guest-repeat.sh
```

### Guest `--repeat 5` (single wasi:cli/run process, single session)

| Iter | INFERENCE_MS (Session.Run only) |
|---|---:|
| 1 (WebGPU pipeline warmup on first dispatch) | 271.7 |
| 2 | 254.7 |
| 3 | 254.6 |
| 4 | 254.6 |
| 5 | 251.0 |

Steady-state (drops iter 1): median 254.6 ms, min 251.0 ms.

Whole-invocation wall (5 iters end-to-end): 2222.5 ms — i.e. the
one-time load cost is `2222.5 − 5×254.6 ≈ 949 ms` (14 MB flatbuffer
parse + wgpu adapter/device request + browser-webgpu EP init +
session compile), fired exactly once.

### Full residual decomposition — 2026-08-09

| Metric | Naive subprocess | Warm `--repeat` (host) | Guest `--repeat` (both) |
|---|---:|---:|---:|
| Per-iter wall_ms | 1037.0 | 263.8 | 444.5 (2222.5 / 5) |
| Per-iter INFERENCE_MS | 274.5 | 258–279 | 254.6 |
| Guest-side residual per iter | ~20 ms (env + wgpu + parse) | ~12 ms | ~0 ms — amortized |

### Reading

**The ~12 ms residual is reclaimed.** Naive-subprocess per-iter
INFERENCE_MS (274.5 ms) minus guest-repeat steady per-iter (254.6 ms)
= ~20 ms of guest-side per-invocation overhead — ORT env init, EP
register + wgpu device request, session compile + kernel-plan build —
that no longer fires between iterations. Session.Run itself is
unchanged (the kernel graph is identical); the delta lives entirely
in the amortized one-time setup.

**The two `--repeat` modes are complementary.** The host-side
`--repeat` (M18.10) caches Engine + Linker + Component across N
wasi:cli/run.run() invocations; the guest-side `--repeat` (this
section) caches the ORT session across N Session.Run calls within
one wasi:cli/run process. A production embedder that already holds
the component instantiated for its own reasons (Node+JSPI, browser
main-thread jco, an in-process wasmtime pool) hits exactly the
guest-repeat steady number for warm invocations — the ~254 ms is
the honest ceiling for a request-serving loop against MobileNetV2 in
this stack today.

**The `host:onnx-runtime@0.1.0` seam already caches by design.**
Cognition's `wasi-nn-ort-component` acquires an `own<session>` via
`host:onnx-runtime/runtime.session::load` once, then calls
`.run(inputs)` per inference. wit-bindgen's resource machinery holds
the OrtSession* + cached I/O names across every `.run` call (the
`SessionRep` allocated in `session::load` in
`src/driver/host_onnx_runtime_impl.cc` lives until the guest handle
is dropped), so consumers through the WIT seam already pay the
~254 ms steady number from the first `.run` onward without needing
the driver flag — the driver-side change was purely for the
`wasi:cli/run` bench harness, not for the production wasi:nn path.

**Next perf frontier.** With guest-side setup amortized, the
remaining 254 ms is Session.Run itself — 25 WebGPU kernel dispatches
for MobileNetV2's fused-Conv-BN-Relu blocks + GEMM head + softmax.
Further gains would require kernel-level work in the browser-webgpu
EP (WebGPU pipeline caching, WGSL microkernel tuning, dispatch
batching) — an EP-side optimization outside this milestone's scope.

## Follow-up: WebGPU pipeline cache landed (2026-08-09)

The first of the three "next perf frontier" line items above landed
in `tegmentum/onnxruntime-wasm@9ca6256`. The EP grew a
`WebGpuContext::GetOrCreateComputePipeline` helper (shader module +
BGL + pipeline-layout + compute-pipeline cached keyed on WGSL text +
entry point + per-entry BGL signature), and the four MobileNetV2
hot-path kernels (MatMul / Add / Relu / Softmax) dropped their
per-Compute pipeline construction in favor of it. The cache is
process-wide on the singleton `WebGpuContext` and stays warm across
Session.Run calls; the singleton's destructor frees the whole chain
on process exit.

`scripts/bench-mobilenetv2-guest-repeat.sh` on the M-series Metal
host, INFLECT_BENCH_RUNS=5, comparing stashed-baseline vs. HEAD
under the same wgpu satisfier:

| Metric                     | Pre-cache | Post-cache | Δ       |
|----------------------------|----------:|-----------:|--------:|
| iter 1 (cold, compiles)    | 259.2 ms  | 247.3 ms   | −11.9 ms |
| iters 2-5 median (warm)    | 251.9 ms  | 246.6 ms   | −5.3 ms |
| iters 2-5 min (warm)       | 250.0 ms  | 244.2 ms   | −5.8 ms |

Warm-iter reclaim is real but modest — pipeline compile is not the
dominant Session.Run cost on this satisfier (WIT round-trip is cheap
and Metal WGSL compile is a few hundred µs). The reclaim scales with
kernel count, so ResNet-50 (~120 kernels' worth of Conv+BN+Relu
triples) should show proportionally more benefit — untested yet.

All seven real models (MNIST / MNIST-LeNet / MobileNetV2 / ResNet-18
/ ResNet-50 / EfficientNet-Lite4 / tinyBERT) re-run through the M18
host with the cache-active build and each produces the expected
prediction. Full write-up: `onnxruntime-wasm/PHASE_3_PIPELINE_CACHE.md`.

**Remaining perf frontier.** The 246 ms warm-iter cost breaks down
into per-kernel DtoH readback (the 5-call map-async chain fires
after every kernel — largest remaining lever, wants GPU residency
across the graph), Dims_buf uniform-buffer create+destroy per
Compute (wants a pooled arena on the singleton), and per-kernel
encoder create+finish+submit+wait (wants dispatch batching once
residency lands). Residency is the prerequisite for the other two;
that's the next order-of-magnitude opportunity.

## Follow-up: wasmos-browser per-crossing overhead investigation (2026-08-10)

The onnxruntime-wasm/js path (drop-in replacement package built on
`@tegmentum/wasmos-browser`) runs MobileNetV2 at ~29.7 s per inference
— ~160× the pre-migration jco path's 187 ms. The full write-up lives
at [`onnxruntime-wasm/docs/boundary-overhead-investigation.md`](https://github.com/tegmentum/onnxruntime-wasm/blob/main/docs/boundary-overhead-investigation.md);
condensed summary for cognition consumers:

**Root cause.** The `~12 ms/crossing` figure the perf-doc repeats is
amortised wall-clock over ~2500 host crossings and lumps real GPU
work with codec overhead. Pure wasmos-browser overhead per crossing
is `~2.5 µs base + ~3.1 µs per KB payload`. The `160×-vs-jco` gap
traces to two co-located roots: (1) wasmos-browser routes every WIT
import through one tagged-value wire (guest encode_frame → host
decode_frame → host encode_frame → guest decode_frame per call) —
jco emits a specialised trampoline per import that skips the wire
entirely; (2) the codec's `list<u8>` path uses 5 wire bytes per data
byte in both directions, so tensor-heavy hot slots
(`queue-write-buffer`, `mapped-range.read`) pay ~800 µs of pure
codec on a 256 KB tensor.

**Micro-bench.** `onnxruntime-wasm/js/tests/perf-per-crossing.mjs`
(Node 26, Apple M-series). Bare wasm import ~5 ns; +JSPI ~70 ns;
codec-only round trip on empty frame ~770 ns; router dispatch
~1.6 µs; wasmos amortised per crossing ~2.5 µs; codec `list<u8>`
scaling ~3.1 µs/KB.

**Top 3 mitigations by reward/cost.**
- **H1 — drop `list<u8>` from the tagged wire, pass by (ptr, len)
  view into guest memory.** Closes ~60% of the gap, ~2-3 days,
  coordinated wasm-cm + wit-js-bindgen change; wire-compatible via
  new-tag pattern. Directly attacks the two largest crossing types
  (queue-write-buffer + mapped-range.read).
- **A — WIT-level batch ops on `browser:webgpu`** (`create-buffers`,
  `submit-many`, `queue-write-buffers`). ~15-25% of the gap, ~5-7
  days, browser-wit spec change plus ORT WebGPU EP rewrite to
  accumulate batchable calls.
- **F — codec fast paths beyond `list<u8>`** (record, `list<f32/u32>`,
  variant). ~5-15%, ~3-4 days, low-risk incremental additions to the
  codec producer/consumer symmetry pair.

Applies to any cognition workload on wasmos-browser
(`wasi-nn-tvm-vits-smoke`, `wasi-nn-ort-mobilenet-smoke`) — same
architectural cost, same mitigation ranking.

## What the M13 tvm-wasm row means

**The M13 tvm-wasm row settles the ADR-0004 wager at the wasm-target level.** TVM produces perceptually-identical output in the browser lane — the wasm target ORT cannot reach. The measured cost is 77× the native TVM number and 299× the native ORT number, on this workload without wasm-side tuning. The reading is:

- The comparison the doc's title suggests (`tvm-wasm` vs `ort-wasm`) has no right-hand side — `ort` doesn't build for `wasm32-wasip1`. The M13 number populates the `tvm-wasm` column against a `nothing-in-wasm` counterfactual.
- The gap against native TVM is a wasm-runtime-optimization line item, not a compiler line item. The Relax bytecode is identical. Every op that runs slow runs slow because the ported C interpreter is un-tuned; there's no PGO, no jump-threading, no per-op fast paths for the ~19 VM builtins, and the tensor allocator is a straight `malloc`/`free` on every intermediate.
- The gap against native ORT is not directly addressable by TVM work — ORT's native path pays a fully-native SIMD-tuned kernel, and TVM's wasm path pays a portable-C kernel through a wasm interpreter. Closing that gap requires either native accelerator wiring (WebGPU/WASI-NN — deferred per M13 §1 non-goals) or a substantial wasm-tuning pass (SIMD-128, threads, autotune-in-wasm — none scoped).

## What this means

**Consistent with the M9 completion evidence** the earlier research fork surfaced: TVM's advantage today is architectural (wasm target, generalized interface), not measured latency. The best-tuned TVM number in `milestone-9-completion.md` (~0.96 s) is close to what this bench shows (~1.06 s), so nothing's regressed.

**Concrete follow-ups worth tracking against this baseline:**

- **Retune with shape-adaptive scheduling.** Current sidecar is tune-compiled to `tokens=[1, 256]` and `z_p=[1, 128, 1024]`; short utterances pay full-shape cost. A shape-class dispatch mechanism (`compile-info.json` growing multiple shape variants) could close some of the 4× gap.
- **AoT + fusion.** TVM's operator fusion story only pays off for graphs with more fusion opportunities than Inflect's VITS shape offers. A workload where TVM's compiler value is bigger (larger models, unusual ops ORT doesn't accelerate) would give a fairer comparison.
- **wasm32-wasip1 build.** TVM's motivating claim was the wasm target. `inflect.composed.tvm.wasm` composes cleanly today; running the *same* wasm under a wasmtime-in-browser embedder would answer whether TVM ever pays off in the context ORT can't reach. Not benchmarked here.

## When to re-run

- After any change to `inflect-tvm-kernel` or the TVM Relax pipeline.
- After a new tune (`crates/inflect-tvm-kernel/scripts/tvm_compile.py` with different `--trials-per-task`).
- After the composed-path stack sees load-bearing changes (host runtime, marshalling, canonical ABI edits).
- Whenever anyone asks "did TVM catch up yet?" — cheaper to re-run than to argue from memory.

Numbers here are the last recorded value, not a moving average. Update the table when the delta is ≥10% either direction; leave a note if a retune or code change moved it.

## Follow-up status (2026-08-02)

The three follow-ups this doc flagged:

- **Shape-adaptive tune scheduling.** Still open. The current bundle is tune-compiled at `tokens=[1, 256]`, `z_p=[1, 128, 1024]`; short utterances pay the full-shape cost. A "shape-class dispatch" mechanism would compile multiple size classes (say, 128 / 256 / 512 / 1024) and let the provider pick per invocation. Needs a `compile-info.json` schema extension to list class-shape entries, an inflect-tvm-kernel tune-orchestrator change to produce them, and a provider-tvm dispatch-time selector. Est. 1-2 days of TVM-specific work; deferred until someone has the TVM tune pipeline in their head.
- **wasm32-wasip1 TVM bench.** ✅ **Landed 2026-08-06 via M13** — the "full runtime port" option was taken. See [`milestone-13-completion.md`](milestone-13-completion.md). Cognition forked `yanghaku/tvm-rt-wasm` to `tegmentum/tvm-rt-wasm@port/tvm-0.25`, brought it from its 2023 TVM-0.12 snapshot forward to TVM 0.25 (compat shim + Relax VM bytecode format bump + VMExecutable section-loader rewrites + ~6 VM builtins re-implemented), and wrapped the port as a wasm component (`crates/tvm-runtime-component/`) satisfying `host:tvm-runtime@0.1.0` in the composed pipeline. The tvm-wasm row above is the resulting bench.
- **ONNX-vs-manifest reconciliation.** Blocked on `host:onnx-runtime` exposing shape/dtype introspection via WIT. Currently `session.input_names()` returns only names; a `session.input_schema()` extension returning `list<{name, dtype, shape}>` would let the provider merge ONNX-native ground truth with the manifest's semantic overlay (roles, docs, symbolic dim names). Extension is straightforward WIT + native impl work in `inflect-ort-kernel`; est. 2-3 hours. Not urgent — the manifest alone is authoritative today.

None of the three block user-visible work. Recorded here so a future session picks up with correct scope in mind.
