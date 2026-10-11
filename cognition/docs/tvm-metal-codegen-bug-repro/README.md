# TVM 0.25 Metal codegen bug — minimum-subgraph reproducer

**Status.** Filed upstream at Apache TVM: https://github.com/apache/tvm/issues/20157.
**Publishable variant.** `minimum_repro_synthetic.onnx` +
`expected_output_synthetic.f32` — synthetic N(0, 0.1) weights, same
topology.  The trained-weight originals (`minimum_repro.onnx`,
`expected_output.f32`) are kept alongside as internal reference and
**must not be published**.
**Prior investigation.** `docs/tvm-025-metal-codegen-bug-repro.md`
(full-decoder characterization + partial ConvTranspose isolation) and
`docs/cross-provider-shootout.md` §8.4 – §8.5.

---

## What this is

`minimum_repro.onnx` is a **174-node subgraph** extracted from the
nano VITS decoder ONNX (`~/git/inflect-tts/inference-nodejs/models/nano/decoder.onnx`)
via `onnx.utils.extract_model`.  It is the smallest prefix of that
decoder that reproduces the Apache TVM 0.25 Metal codegen bug **in a
fresh Python subprocess**, meaning a single `python3 repro.py`
invocation deterministically demonstrates the divergence — no
in-process priming, no non-determinism across runs.

`minimum_repro_synthetic.onnx` is the same 174-node graph (identical
node names, initializer names/dtypes/shapes, and topology) with all
float initializers replaced by i.i.d. `N(0, 0.1)` samples seeded
deterministically.  The bug reproduces on this synthetic variant at
`cosine=0.7556`, `max_abs_delta=4.05`, `RMS(delta)=76% of oracle RMS`
— byte-exact across 8+ consecutive fresh subprocesses — confirming
the bug is a scheduling / lowering interaction, not a weight-dependent
numerical accident.  See `scratchpad/try_distributions.py` for the
distribution sweep that fixed on `N(0, 0.1)` as the choice that
maximises the signal without pushing intermediate activations out of
range.

Compared to the 410-node full decoder in the prior repro doc, this is
~2.4× smaller (3.4 MB ONNX vs 12.5 MB) and — crucially — **removes the
compile-to-compile "non-determinism"** that report §5.1 flagged: once
the harness is one target per subprocess, Metal output is byte-exact
identical across N runs and byte-exactly different from the LLVM
oracle by cosine=0.802 (trained weights) / 0.7556 (synthetic).

## Bug summary

Apache TVM 0.25 (`apache-tvm==0.25.0.post1`, arm64-apple-darwin, pip
wheel) compiles the same Relax IR to two backends and produces:

| Backend | vs LLVM oracle | Notes |
|---|---|---|
| **LLVM** | cosine = 1.000000 | Reference (correct) |
| **Metal** (synthetic weights, publishable) | **cosine = 0.7556** | max_abs_delta 4.05; deterministic across 8+ fresh subprocesses |
| **Metal** (trained weights, internal) | **cosine = 0.802** | max_abs_delta 3.58; deterministic across fresh subprocesses |
| **Metal** (full decoder, prior repro) | cosine 0.01 – 0.11 | see §Reproducibility below |

The output goes silently wrong — no exception, no diagnostic — with
inference latency actually 5× faster than LLVM.  This is the class of
bug that a benchmark harness that only measures wall time (as
cognition's cross-provider shootout §8 does) would report as an
extraordinary Metal win rather than as a correctness failure.

## Files

| File | Purpose |
|---|---|
| `minimum_repro_synthetic.onnx` | **Publishable.** 174-node subgraph, ONNX opset 17, synthetic `N(0, 0.1)` weights |
| `expected_output_synthetic.f32` | **Publishable.** LLVM oracle output for synthetic weights, raw fp32 little-endian, shape `[1, 144, 1024]` (589 824 bytes) |
| `expected_output_synthetic.npy` | Same, NumPy `.npy` format for convenience |
| `minimum_repro.onnx` | **Internal.** Same topology with trained VITS-nano weights — do NOT publish |
| `expected_output.f32` / `.npy` | **Internal.** LLVM oracle for the trained-weight variant |
| `repro.py` | Driver — compiles both targets, prints correctness table. `--model FLAG` toggles between variants |
| `UPSTREAM_DRAFT.md` | Filed upstream GitHub issue body |

## Environment

- macOS 15.5, arm64 (Apple Silicon)
- Python 3.13
- `apache-tvm==0.25.0.post1` (pip wheel — LLVM + Metal codegen only;
  Vulkan/CUDA not compiled in)
- `onnx>=1.16`
- **Requires a Metal-capable GPU device** (Apple Silicon or Intel Mac
  with Metal 2+).  Non-Metal hosts will fail with "no Metal device
  available".

The bug has not been re-tested on `tvm` main / 0.26; fix or regression
status upstream is unknown.

## How to run

```
python3 repro.py                # default — fresh subprocess per target
python3 repro.py --in-process   # both targets in one process
```

Expected output on a broken 0.25 wheel (synthetic-weight default):

```
=== fresh-subprocess mode: LLVM and Metal each in their own Python process ===
[llvm] compile=... ms  run=... ms  shape=(147456,)
[metal] compile=... ms  run=... ms  shape=(147456,)

=== correctness vs expected_output.f32 (LLVM oracle) ===
  LLVM   vs reference: cosine=1.000000  max_abs_delta=0.0000e+00
  METAL  vs reference: cosine=0.755631  max_abs_delta=4.0493e+00
  LLVM   vs METAL:      cosine=0.755631
...
==> BUG REPRODUCED: Metal cosine 0.7556 < 0.9999
```

If Metal produces `cosine >= 0.9999`, either the bug is fixed upstream
or the current environment doesn't trigger it.

## Reproducibility notes

The bisection also exposed a **second, related observation** that the
prior full-decoder repro report attributed to "compile-time
non-determinism":

- In a **fresh subprocess** that compiles only one Metal target, this
  174-node graph deterministically produces `cosine=0.802` vs LLVM
  across N=5+ runs — byte-exact identical Metal outputs each time.
- In **the same Python process**, a smaller 170-node prefix
  (`/flow/flows.0/enc/res_skip_layers.0/Conv_output_0`) compiles to
  correct Metal output on the *first* Metal call, then produces
  divergent output on the *second* Metal call within the same process
  — and that divergent output is deterministic across compiles 2..N.
- The full 410-node decoder from the prior repro likewise diverges on
  the first Metal compile in a fresh subprocess (cosine ~0.05 – 0.11),
  so the "in-process state carryover" pathway is only one of the ways
  the bug manifests; a large enough graph triggers it cold.

Practically: the fresh-subprocess minimum in this directory is what a
maintainer should reproduce and bisect against.  The in-process
observation is worth mentioning in the upstream report because it
hints at a compilation-cache / device-state failure mode that could
narrow the search space — see `UPSTREAM_DRAFT.md` §"Additional
observations".

## What was ruled out during bisection

- **Standalone `nn.conv1d_transpose`**: LLVM and Metal agree byte-exactly
  at cognition's HiFi-GAN shapes (`[1,128,1024] × [128,64,16]
  stride=8`) — `scratchpad/min_repro_convtranspose1d.py`.  The bug
  is NOT in a single-op ConvTranspose1D lowering.
- **Three complete flow-block prefixes** (nodes 0 – 154; three
  WaveNet-style residual coupling blocks including gated
  `tanh × sigmoid` activations): LLVM and Metal agree
  (cosine=1.0000000).  Same op pattern, less stacked depth — no bug.
- **First half of the fourth flow block** (nodes 155 – 170): still
  agrees fresh-subprocess.
- **First `Conv + Slice + Sigmoid + Tanh + Mul + Conv` of the fourth
  flow block** (node 174 output — this subgraph): triggers the
  divergence.  Neither the individual ops nor the gated activation
  pattern is novel — the same pattern appears in nodes 0 – 154 without
  triggering — so the bug is a stacked-depth / scheduling / memory-reuse
  interaction, not a single-op codegen defect.

Full bisection table:

| Anchor (subgraph output) | Nodes | Fresh-proc cosine | In-process cosine |
|---|---:|---:|---:|
| `flow.6/post/Conv` (1 flow block) | 49 | 1.000000 | 1.000000 |
| `flow.4/post/Conv` (2 blocks) | 102 | – | 1.000000 |
| `flow.2/post/Conv` (3 blocks) | 155 | – | 1.000000 |
| `flow.0/pre/Conv` (4 blocks, pre only) | 162 | – | 1.000000 |
| `flow.0/enc/in_layers.0/Conv` | 164 | – | 1.000000 |
| `flow.0/enc/res_skip_layers.0/Conv` | 170 | **1.000000** | **0.905** *(in-proc, run ≥ 2)* |
| `flow.0/enc/Slice_1_output_0` | 171 | 1.000000 | 0.914 |
| `flow.0/enc/Add_output_0` | 172 | 1.000000 | 1.000000 |
| `flow.0/enc/Mul_output_0` (mask × add) | 173 | 1.000000 | 0.832 |
| **`flow.0/enc/in_layers.1/Conv`** *(this repro)* | **174** | **0.802** | **0.802** |
| `flow.0/enc/res_skip_layers.1/Conv` | 180 | 0.794 | 0.706 |
| `flow.0/post/Conv` (4 blocks) | 208 | 0.645 | 0.645 |
| `/dec/conv_pre/Conv` | 215 | 0.648 | 0.648 |
| `/dec/ups.0/ConvTranspose` | 217 | 0.046 | 0.046 |
| `waveform` (full decoder) | 410 | 0.05 – 0.11 | 0.01 – 0.11 |

The 174-node anchor is the shallowest that reproduces
fresh-subprocess.  Detailed scripts are in
`/private/tmp/claude-501/-Users-zacharywhitley-git-cognition/<session>/scratchpad/`:
`bisect_subgraph.py`, `fresh_proc_bisect.py`, `single_target_run.py`,
`repro_isolated.py`, `repro_stability.py`.

## Determinism of the input

The input tensors are baked into `repro.py`:

- `z_p` shape `[1, 128, 1024]` fp32, entry `[0, c, f]` = `sin(2π·(c·3+f)/128) · 0.5`
- `y_mask` shape `[1, 1, 1024]` fp32, all-ones

These are the same tensors cognition's `wasi-nn-vits-smoke::build_z_p /
build_y_mask` produce, so the LLVM oracle output here is directly
comparable to the reference waveform archived at
`web/test/fixtures/vits-reference-waveform.f32` for the full decoder.

## Impact estimate (cognition-internal)

The prior repro doc reports Metal-if-it-worked warm inference at
~70 ms for the full decoder, vs cognition's post-Option-B warm-median
~805 ms (`docs/tvm-adopt-post-optionb-attribution.md`).  If the Metal
codegen were fixed and cognition could adopt a native-TVM-Metal
baseline for the shootout §8 comparison instead of the LLVM-only
baseline (2409 ms warm median), the "native TVM ratio" in the shootout
would change from:

- **today** (LLVM baseline): cognition adopt is 1.5 – 3.0× faster
  than native TVM on wall (§8.2).
- **if Metal worked** (Metal baseline extrapolated at ~70 ms): native
  TVM would be **~11× faster** than cognition adopt on this workload.

The 11× figure is directional; a real measurement would need
the bug fixed and a re-run.  For §8 the honest framing remains "the
`(program)` bucket is Dawn/Metal native GPU work that the wasm+JSPI
stack doesn't shave", so the Metal codegen fix would shift TVM's
positioning claim from "cognition beats native TVM" (current) to
"native TVM outperforms cognition on the tuned-Metal path, unchanged
on the LLVM path" — a meaningful correction to §8's cross-provider
narrative that the fix would enable.

## Upstream filing

Filed at Apache TVM on 2026-08-18 using the synthetic-weight variant:
https://github.com/apache/tvm/issues/20157.  The issue body is
`UPSTREAM_DRAFT.md`.  Attachments:

- `minimum_repro_synthetic.onnx` (~3.4 MB) — synthetic-weight ONNX
- `expected_output_synthetic.f32` (589 824 bytes) — LLVM oracle
- `repro.py` — driver, defaults to the synthetic variant

The trained-weight `minimum_repro.onnx` / `expected_output.f32` are
retained locally as internal reference only.
