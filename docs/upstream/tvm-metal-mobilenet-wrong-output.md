# [Bug][Metal] Metal target produces silently-wrong, NON-deterministic output for MobileNetV2 (logits ~1e8-1e12x oracle, argmax varies across runs)

## Environment

- TVM: `apache-tvm==0.25.0.post1` (pip wheel)
- OS: macOS 15.5 (24F74), arm64 (Apple Silicon)
- Hardware: Apple M2 Max, Metal 3
- Python: 3.13
- Backends compiled into the wheel: LLVM (host), Metal.

## Expected behaviour

Compiling the standard MobileNetV2 ONNX (opset 17,
`torchvision.models.mobilenet_v2` export) through
`tvm.relax.frontend.onnx.from_onnx` and building for
`Target({"kind": "llvm", "mcpu": "apple-latest"})` vs
`Target({"kind": "metal"}, host={"kind": "llvm"})`, then executing under
`relax.VirtualMachine` with identical `[1, 3, 224, 224]` fp32 input,
should produce numerically equivalent `[1, 1000]` logits within
float32 rounding tolerance.

Reference (verified against ONNX Runtime and PyTorch):

```
argmax=470, argmax_value=15205.5078
output range [-10152.86, 15205.51]
```

## Actual behaviour

LLVM produces the expected output on every run. Metal produces output
that is (a) uncorrelated with LLVM by many orders of magnitude and
(b) **non-deterministic across fresh Python subprocesses** — the
argmax index and the logit magnitudes both change from run to run:

| Run | Metal argmax | Metal argmax_value  | Metal output range          |
| --- | ------------ | -------------------:|:---------------------------- |
| 1   |          867 |       6.20e11       | [-4.61e11, 6.20e11]         |
| 2   |          867 |       1.99e12       | [-1.48e12, 1.99e12]         |
| 3   |          620 |       9.73e07       | [-7.21e07,   9.73e07]       |

The LLVM oracle in every corresponding run reports
`argmax=470, argmax_value=15205.5078` byte-exact. So the wrong-Metal
divergence is not a random-input artifact — the input tensor is
identical across all runs; only the Metal-compiled schedule's output
varies.

The bug is silent — no exception, no diagnostic. Warm inference on
Metal is ~40x faster than LLVM in wall time, so a bench harness that
only measures latency would report an extraordinary Metal win rather
than a correctness failure.

## Reproducer

Self-contained Python driver (~40 lines):
https://github.com/zacharywhitley/cognition/blob/main/scripts/tvm-metal-mobilenet-repro.py

To reproduce:

```
git clone https://github.com/zacharywhitley/cognition
cd cognition
pip install "apache-tvm==0.25.0.post1" "onnx>=1.16" numpy
export ONNX=/path/to/mobilenetv2.onnx
export SAMPLE=/path/to/mobilenetv2_sample.bin
python3 scripts/tvm-metal-mobilenet-repro.py
```

The ONNX and sample fixture are the standard MobileNetV2 export used
by ONNX Runtime's own test suite (from
`~/git/onnxruntime-wasm/tests/fixtures/` in this reproducer's
environment); any equivalent MobileNetV2 opset-17 ONNX + `[1, 3, 224,
224]` fp32 sample bytes reproduces the same divergence — the bug is
not weight-dependent.

Run the script three times back-to-back and the Metal argmax +
magnitude will vary while LLVM stays byte-exact.

## Relationship to #20157

Filed alongside apache/tvm#20157, which reports the same class of bug
on a HiFi-GAN-style Relax graph (VITS decoder subgraph, 174 nodes,
cosine=0.7556 vs LLVM). That case is deterministic-wrong. This
MobileNetV2 case is **non-deterministic-wrong** — the wrong output
differs across fresh subprocesses even with identical inputs, which
suggests uninitialized-memory or scheduling-race semantics in
addition to whatever primary codegen defect #20157 targets.

Both cases produce silently-wrong output with LLVM oracle intact under
the same Relax IR, both on the same TVM 0.25 pip wheel. If they share
a root cause, this repro exercises a distinct symptom (non-determinism)
that may narrow the search — the VITS repro's determinism suggested
"deterministic wrong schedule"; MobileNetV2's non-determinism
suggests something reading uninitialized state.

## Additional context

- Same MobileNetV2 ONNX runs correctly on TVM's WebGPU target (Relax
  VM through a wasm-side loader) via
  `Target({"kind": "webgpu"}, host={"kind": "llvm", "mtriple": "wasm32-wasi"})`.
  So the bug is Metal-codegen-specific, not something in the
  MobileNetV2 ONNX or the Relax IR itself.
- LLVM output matches ONNX Runtime output byte-exact on the same
  input; argmax=470 corresponds to ImageNet class 470 ("panpipe,
  pandean pipe, syrinx"), the expected top-1 for the fixture image.
