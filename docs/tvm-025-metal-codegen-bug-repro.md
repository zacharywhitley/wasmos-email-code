# TVM 0.25 Metal codegen bug — VITS decoder repro

**Filed as follow-up to** [`cross-provider-shootout.md` §8.5 item 1](cross-provider-shootout.md#85-follow-ups-the-tvm-baseline-identifies).
**Prior evidence**: `cross-provider-shootout.md` §8.4.
**Status**: repro reproduced and characterised locally; upstream-ready
report body below (§7); **NOT yet filed** — cognition ships VITS-nano
decoder ONNX derivatives, and the decision to publish the model in a
public issue is the user's, not this doc's.

---

## 1. Summary

Apache TVM 0.25 (pip wheel `apache-tvm==0.25.0.post1`, arm64-apple-
darwin) compiles cognition's nano VITS decoder ONNX (`onnx.load` →
`onnxsim.simplify` → `relax.frontend.onnx.from_onnx` → `tvm.compile`,
Relax path) to two backends:

- **LLVM** (`target="llvm"`, arm64-apple-darwin, CPU): output is
  numerically correct — cosine ≥ 0.9999 vs cognition's reference
  waveform, SNR ~60 dB. Warm-inference median ~2 – 4 s per call at
  ambient load.
- **Metal** (`target="metal"` with LLVM host): output is uncorrelated
  with the LLVM oracle — cosine 0.01 – 0.11 (**varies across fresh
  compiles of the same IR** — see §5.1), SNR negative. Warm-inference
  median 70 – 130 ms.

The LLVM path also byte-exactly matches a pre-tuned `decoder.so`
compiled from the same ONNX via a separate 300-trial Ansor tuning
pipeline (`nano-tvm-tp16`) — so the ONNX → Relax translation and the
LLVM lowering are both known-correct. Only the Metal codegen path
diverges.

Prior related work in cognition:
[`docs/tvm-webgpu-tail-nondeterminism-investigation.md`](tvm-webgpu-tail-nondeterminism-investigation.md)
documents a **separate** Dawn/Metal-shader-level nondeterminism in the
tail sample of ConvTranspose kernels on the WebGPU codegen path. The
present bug is on the *native* TVM Metal codegen path (different
lowering), but the error class (Metal + ConvTranspose upsampling in a
HiFi-GAN-style decoder) is suggestively similar.

## 2. Environment

- macOS 15.5, arm64, Apple Silicon (12 cores)
- Python 3.13
- `apache-tvm==0.25.0.post1` (pip wheel; LLVM + Metal codegen enabled;
  Vulkan and CUDA codegens **not** compiled into the wheel — verified
  by `tvm.compile(mod, Target("vulkan"))` raising
  `Cannot find global function target.build.vulkan`)
- `onnx==1.16.x`, `onnxsim`

## 3. Steps to reproduce (native Python bindings)

The two-liner is: same ONNX, same input, two targets, waveforms
disagree. Full driver at
`scratchpad/save_waveforms.py` (below is the shape of it):

```python
import numpy as np, onnx, onnxsim, tvm
from tvm import relax
from tvm.relax.frontend.onnx import from_onnx

model = onnx.load("nano/decoder.onnx")
model, _ = onnxsim.simplify(
    model, overwrite_input_shapes={
        "z_p":    [1, 128, 1024],
        "y_mask": [1,   1, 1024],
    },
)
mod = from_onnx(model, keep_params_in_input=False)

# Deterministic input: nano VITS decoder's `build_z_p` sine + all-ones y_mask.
ch = np.arange(128, dtype=np.float32).reshape(-1, 1)
f  = np.arange(1024, dtype=np.float32).reshape(1, -1)
z_p    = (np.sin(2 * np.pi * (ch * 3 + f) / 128) * 0.5).reshape(1, 128, 1024)
y_mask = np.ones((1, 1, 1024), dtype=np.float32)

def run(target, dev):
    ex = tvm.compile(mod, target)
    vm = relax.VirtualMachine(ex, dev)
    out = vm["main"](tvm.runtime.tensor(z_p, dev),
                     tvm.runtime.tensor(y_mask, dev))
    dev.sync()
    return (out.numpy() if hasattr(out, "numpy") else out[0].numpy()).ravel()

wf_llvm  = run(tvm.target.Target({"kind":"llvm","mtriple":"arm64-apple-darwin"}),
               tvm.runtime.cpu())
wf_metal = run(tvm.target.Target({"kind":"metal"},
                                 host={"kind":"llvm","mtriple":"arm64-apple-darwin"}),
               tvm.metal(0))

def cos(a, b):
    return float(np.dot(a, b) / (np.linalg.norm(a) * np.linalg.norm(b)))

print("LLVM vs METAL cosine:", cos(wf_llvm, wf_metal))
# Expected: ~1.0. Observed: 0.01 – 0.07 (varies across Metal compiles).
```

Cognition's exact driver (with the correctness gate the shootout uses)
is `scratchpad/bench_native_tvm_vits.py`; the LLVM/Metal comparison
that saves waveforms to disk is `scratchpad/save_waveforms.py`.

Inputs are fully deterministic (fixed sine formula, all-ones mask).
Reference fixture is `web/test/fixtures/vits-reference-waveform.f32`
— 262 144 f32 samples captured from cognition's Dawn/Metal WebGPU
lane on the same sine input.

## 4. Expected output vs actual output

| Backend | vs `vits-reference-waveform.f32` |
|---|---|
| LLVM (CPU) | cosine=**0.9999995**, max_abs=5.03e-3, SNR=**59.77 dB** |
| Metal (GPU) | cosine 0.014 – 0.114 (five fresh compiles, none correct — see §5.1), max_abs ~0.09 – 0.11, SNR negative |
| LLVM ↔ Metal (bug isolation) | cosine 0.015 – 0.114 — Metal is uncorrelated with the known-good LLVM oracle on the *same* graph |

Sample values (sine input, first 8 f32 output samples):

```
LLVM:  [ 0.01056,  0.01145,  0.01100,  0.01175,  0.01215,  0.01231,  0.01102,  0.00872]
Metal: [-0.01044, -0.00983, -0.01078, -0.01294, -0.00932, -0.00445, -0.00313, -0.00876]
```

Waveform bytes archived (both 262 144 × f32, 1 MB each):

- `scratchpad/waveform_llvm.f32` (LLVM, correct)
- `scratchpad/waveform_metal.f32` (Metal, wrong)

## 5. Observations

### 5.1 Metal output varies across compiles

Independent fresh compiles of the same Relax IR (same ONNX, same
`from_onnx` call, same target spec) on the same host produced
different Metal outputs, none of them correct:

| Run | source | Metal vs LLVM oracle cosine | Metal vs reference cosine |
|---|---|---|---|
| A | `scratchpad/metal_bench.log`, 2026-08-12 | – | 0.0141 |
| B | `scratchpad/save_waveforms.py`, 2026-08-13 | 0.0673 | 0.0673 |
| C1 | `scratchpad/metal_nondet_check.py` run 1 | 0.1136 | 0.1136 |
| C2 | same driver, run 2 | 0.0399 | 0.0399 |
| C3 | same driver, run 3 | 0.0152 | 0.0152 |

Cross-comparisons of Metal outputs (C1 vs C2 vs C3):

| Pair | cosine | max_abs_delta |
|---|---|---|
| C1 vs C2 | 0.0255 | 6.5e-2 |
| C1 vs C3 | 0.0746 | 7.7e-2 |

Metal outputs are uncorrelated **with each other** as well as with the
LLVM oracle. This is a very strong signal that the bug is not a
deterministic algebraic error (wrong stride / wrong padding / wrong
layout) — those would produce a **repeatable** wrong output.

This rules out a purely algebraic codegen error (e.g. wrong stride
computation) and points at either:
- A **compile-time non-determinism** (e.g. schedule search picks a
  different kernel per invocation and one variant is buggy while
  another is more/less buggy — the compile-time nondeterminism itself
  is very unusual for TVM's default lowering pipeline, so this would
  be a distinct upstream bug of its own), or
- A **runtime race / uninitialised memory** (e.g. a thread-group
  reduction that reads past the initialised region, so the wrongness
  depends on whatever previous kernel wrote to that memory; also
  consistent with the max_abs_delta staying in the 0.06 – 0.10 range
  regardless of which "wrong" the output is).

Cognition's prior work at
`docs/tvm-webgpu-tail-nondeterminism-investigation.md` traced a
related class of bug in Dawn/Metal ConvTranspose kernels — WebGPU
codegen path, not this one, but the failure mode (Metal +
ConvTranspose, output varies) is suggestively parallel.

### 5.2 Standalone ConvTranspose1D on Metal does NOT reproduce

A hand-written Relax module with a single `nn.conv1d_transpose`
op, using the same HiFi-GAN vocoder shapes VITS-nano uses
(`[1,128,1024] × [128,64,16] stride=8 pad=8`, plus stages 2 and a
smoke shape), produces **byte-exact** LLVM ↔ Metal agreement:

```
=== hifigan_stage1: N=1 C_in=128 C_out=64 L_in=1024 K=16 S=8 ===
  cosine=1.0000000 max_abs_delta=0.0000e+00
=== hifigan_stage2: N=1 C_in=64  C_out=32 L_in=8192 K=16 S=8 ===
  cosine=1.0000000 max_abs_delta=0.0000e+00
=== small_smoke:    N=1 C_in=8   C_out=4  L_in=64   K=4  S=2 ===
  cosine=1.0000000 max_abs_delta=0.0000e+00
```

Driver: `scratchpad/min_repro_convtranspose1d.py`.

**Conclusion**: the bug is NOT in a single-op ConvTranspose1D Metal
lowering. It reproduces only in the fuller decoder graph — so either
another op is at fault, a specific fusion pattern is, or the
interaction between operators (memory reuse, scheduling) triggers it.

### 5.3 Op inventory of the failing graph

From `onnxsim.simplify` output on the full decoder (410 nodes after
simplification):

```
441 Constant       88 Add       17 Tanh        4 Split       4 Neg
114 Conv           69 LeakyRelu 16 Sigmoid     4 Sub         4 Exp
109 Slice          49 Mul       24 Shape        4 Concat     4 ConvTranspose
                                24 ConstantOfShape          4 Div
```

Suspects (not exhaustive), roughly ordered:
1. **Fused Conv + LeakyRelu** on Metal (114 Convs is dominant compute)
2. **Sigmoid × Tanh gated activations** on Metal (`z * σ(a) + tanh(b)`
   pattern common in HiFi-GAN residual blocks)
3. **Slice / Concat** interactions on Metal — dynamic-shape codegen has
   historically been a Metal weak spot
4. **ConvTranspose in a larger fused block** (the standalone op works,
   but as part of a larger schedule may hit a memory-alias bug)

### 5.4 Timing on the wrong-output path (for context, not for
correctness use)

- Metal compile: 14 – 34 s (first pass; onnxsim+from_onnx dominate on
  cold Python startup)
- Metal cold call: 2.87 s
- Metal warm 5-iter median: 70.28 ms
- LLVM warm 5-iter median: 2408 ms (untuned)

If the Metal path were correct, this would be a ~34× speedup over
untuned LLVM and a ~11× speedup vs cognition's `wasi-nn-tvm-webgpu-hybrid`
adopt lane (median 805 ms). The number is real; the output is not.

## 6. Bisection notes and unknowns

- **Did not bisect at the ONNX subgraph level.** ONNX subgraph
  extraction (isolate first N nodes, compile, compare Metal vs LLVM)
  is the right next step but was time-boxed out of this pass. The
  standalone ConvTranspose1D test (§5.2) is a partial bisect — it
  rules out the simplest hypothesis.
- **Did not try disabling Relax passes.** A per-pass A/B (compile with
  each optimisation pass individually disabled, see which one
  introduces the divergence) is another next step; deferred.
- **Did not try Metal codegen with fp16 disabled explicitly** — the
  wheel's Metal target defaults were used unmodified.
- **Did not try TVM main / TVM 0.26**. Fix or regression status
  upstream is unknown.

## 7. Upstream-report-body (ready to copy into a GitHub issue)

> **NB**: Before filing, decide whether posting the VITS nano decoder
> ONNX publicly is acceptable. If not, either attach a stripped-down
> ONNX (e.g. first N Conv blocks up to the first divergence) or link
> a minimal-reproducing subgraph derived by ONNX
> `onnx.utils.extract_model`. The current repro uses the full 12.5 MB
> ONNX from cognition's `inflect-tts/inference-nodejs/models/nano/`
> tree.

---

**Title**: `[Bug][Metal] Metal codegen produces silently-wrong output for a HiFi-GAN-style ONNX decoder (cosine 0.01 – 0.07 vs LLVM 0.9999995 on identical Relax IR)`

**Body**:

### Environment

- TVM: `apache-tvm==0.25.0.post1` (pip wheel)
- OS: macOS 15.5, arm64 (Apple Silicon, 12 cores)
- Python: 3.13
- ONNX: 1.16.x, `onnxsim`

### What I expected

Compiling the same ONNX model via
`onnx.load → onnxsim.simplify → from_onnx → tvm.compile` for LLVM and
Metal, and running via `relax.VirtualMachine`, should produce
numerically-equivalent outputs (within fp32 tolerance) on the same
input.

### What actually happened

LLVM output matches a reference waveform (independently captured via a
separate tuned pipeline) at cosine=0.9999995, SNR=59.77 dB. Metal
output on the same graph is uncorrelated with LLVM: cosine in the
range **0.01 – 0.11** vs LLVM oracle. Five fresh compiles of the same
Relax IR to the Metal target on the same host produced **five
different wrong outputs**:

| Compile | Metal-vs-LLVM cosine |
|---|---|
| A (2026-08-12) | 0.014 |
| B (2026-08-13, driver 1) | 0.067 |
| C1 (2026-08-13, driver 2, run 1) | 0.114 |
| C2 (run 2) | 0.040 |
| C3 (run 3) | 0.015 |

The bug is non-deterministic across compiles of the same IR — Metal
outputs are also uncorrelated with **each other** (C1↔C2 cosine=0.026,
C1↔C3 cosine=0.075).

### Reproduction

```python
import numpy as np, onnx, onnxsim, tvm
from tvm import relax
from tvm.relax.frontend.onnx import from_onnx

model = onnx.load("nano/decoder.onnx")
model, _ = onnxsim.simplify(model, overwrite_input_shapes={
    "z_p": [1, 128, 1024], "y_mask": [1, 1, 1024],
})
mod = from_onnx(model, keep_params_in_input=False)

ch = np.arange(128, dtype=np.float32).reshape(-1, 1)
f  = np.arange(1024, dtype=np.float32).reshape(1, -1)
z_p = (np.sin(2 * np.pi * (ch * 3 + f) / 128) * 0.5).reshape(1, 128, 1024)
y_mask = np.ones((1, 1, 1024), dtype=np.float32)

def run(target, dev):
    ex = tvm.compile(mod, target)
    vm = relax.VirtualMachine(ex, dev)
    out = vm["main"](tvm.runtime.tensor(z_p, dev),
                     tvm.runtime.tensor(y_mask, dev))
    dev.sync()
    return (out.numpy() if hasattr(out, "numpy") else out[0].numpy()).ravel()

wf_llvm  = run(tvm.target.Target({"kind":"llvm","mtriple":"arm64-apple-darwin"}),
               tvm.runtime.cpu())
wf_metal = run(tvm.target.Target({"kind":"metal"},
                                 host={"kind":"llvm","mtriple":"arm64-apple-darwin"}),
               tvm.metal(0))

def cos(a, b):
    return float(np.dot(a, b) / (np.linalg.norm(a) * np.linalg.norm(b)))

print("LLVM vs METAL cosine:", cos(wf_llvm, wf_metal))
# Expected: ~1.0.  Observed: 0.01 – 0.07 (non-deterministic across compiles).
```

Graph: 410 ops after `onnxsim.simplify`, dominated by 114 Conv, 69
LeakyRelu, 88 Add, 17 Tanh, 16 Sigmoid, 4 ConvTranspose. HiFi-GAN-
style vocoder head.

### Isolation notes (partial)

- Isolating the ConvTranspose1D op alone (hand-written Relax module,
  same HiFi-GAN shapes: `[1,128,1024] × [128,64,16] stride=8`) shows
  **byte-exact** LLVM ↔ Metal agreement. So the bug is not in a
  standalone ConvTranspose1D lowering.
- LLVM output for the full graph is confirmed correct by an
  independent Ansor-tuned `.so` compile of the same ONNX matching it
  to ~1e-6.
- Vulkan target could not be tested — this wheel does not include
  `target.build.vulkan`.

### Ask

- Is this a known-fixed issue in main / 0.26?
- If not, guidance welcome on which Relax pass or Metal-codegen phase
  to bisect against — the compile-time non-determinism suggests a
  scheduling / memory-planning stage, not the low-level shader
  codegen, but I have not confirmed.

I can share the full ONNX privately if needed, or reduce further to a
smaller subgraph if pointed at a suspicious pass.

---

## 8. Publishability recommendation

- **Full-decoder repro** (this doc): reproducible, well-characterised,
  but requires the 12.5 MB nano VITS decoder ONNX to be public.
  Cognition ships that ONNX as part of the `inflect-tts` model set;
  publishing the exact file in an upstream TVM issue is a
  decision for whoever owns the model licensing.
- **Minimum-subgraph repro**: not yet extracted. If the model can't be
  published as-is, next step is:
  1. `onnx.utils.extract_model` to trim the graph node-by-node from
     both ends, recompile Metal after each trim, check when Metal
     output stops diverging from LLVM
  2. First subgraph that reproduces the divergence is the actionable
     minimum
  3. This is a ~30 – 90 min task depending on how many bisection
     rounds it takes; not blocked on anything cognition-internal
- **Standalone-op repro**: attempted for ConvTranspose1D — does not
  reproduce (§5.2). Would need to try Conv, fused Conv+LeakyRelu, and
  the sigmoid/tanh gated pattern before shipping a "single-op" repro
  upstream.

Recommendation: **do not file upstream as-is** until either the
model-publication question is settled *or* subgraph bisection has
produced a synthetic-weights minimum repro. Both are cheap follow-ups.

## 9. Artifacts

All in `scratchpad/` (not committed — same discipline as §7/§8 native-
baseline scripts in the shootout doc):

- `bench_native_tvm_vits.py` — original benchmark driver (LLVM + Metal
  with correctness gate)
- `save_waveforms.py` — LLVM and Metal one-shot compare, saves
  waveforms to `waveform_llvm.f32` / `waveform_metal.f32`
- `sanity_native_vs_oracle.py` — cross-check native TVM vs fork's LLVM
  oracle on the fork's random_normal input
- `min_repro_convtranspose1d.py` — standalone ConvTranspose1D
  counterexample (does NOT reproduce the bug)
- `metal_nondet_check.py` — runs the Metal compile+run N times to
  quantify compile-to-compile non-determinism
- `waveform_llvm.f32`, `waveform_metal.f32` — 262 144-sample f32
  waveforms, 1 MB each
- `metal_bench.log`, `sanity_metal_fork.log` — 2026-08-12 baseline
  bench logs referenced in the shootout §8.4

Fixture (external to cognition, cognition-adjacent):

- `~/git/inflect-tts/inference-nodejs/models/nano/decoder.onnx` — the
  input ONNX, 12.5 MB, source of cognition's shipped
  `nano-tvm/decoder.so`
