#!/usr/bin/env python3
"""Minimum repro: TVM 0.25 Metal codegen produces wrong output for
MobileNetV2. LLVM target produces argmax=470, argmax_value~15205;
Metal target produces a wildly different argmax with logits ~2000x
larger. Same Relax IR, only the target differs.

Related: apache/tvm#20157 (VITS HiFi-GAN-style graph, same class).

Usage:
    ONNX=~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx \\
    SAMPLE=~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2_sample.bin \\
    python3 scripts/tvm-metal-mobilenet-repro.py
"""

from __future__ import annotations
import os
import sys
from pathlib import Path

import numpy as np
import onnx
import tvm
from tvm import relax
from tvm.relax.frontend.onnx import from_onnx


def compile_and_run(mod, target_kind, sample):
    if target_kind == "llvm":
        target = tvm.target.Target({"kind": "llvm", "mcpu": "apple-latest"})
        dev = tvm.cpu(0)
    else:  # metal
        target = tvm.target.Target({"kind": "metal"}, host={"kind": "llvm"})
        dev = tvm.metal(0)
    ex = relax.build(mod, target)
    vm = relax.VirtualMachine(ex, dev)
    x = tvm.runtime.empty(sample.shape, dtype="float32", device=dev)
    x.copyfrom(sample)
    out = vm["main"](x).numpy()
    return out


def main() -> int:
    onnx_path = Path(os.environ.get("ONNX", str(Path.home() / "git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx")))
    sample_path = Path(os.environ.get("SAMPLE", str(Path.home() / "git/onnxruntime-wasm/tests/fixtures/mobilenetv2_sample.bin")))
    if not onnx_path.exists() or not sample_path.exists():
        print(f"ERR: fixtures missing: {onnx_path} + {sample_path}", file=sys.stderr)
        return 1

    print(f"TVM {tvm.__version__} — MobileNetV2 Metal-vs-LLVM correctness repro")
    print(f"  onnx: {onnx_path}")
    print(f"  sample: {sample_path}")

    onnx_model = onnx.load(str(onnx_path))
    sample = np.fromfile(str(sample_path), dtype=np.float32).reshape(1, 3, 224, 224)

    for target_kind in ("llvm", "metal"):
        print(f"\n=== target={target_kind} ===")
        mod = from_onnx(onnx_model, keep_params_in_input=False)
        out = compile_and_run(mod, target_kind, sample)
        argmax = int(out.argmax())
        argmax_value = float(out.flat[argmax])
        out_min, out_max = float(out.min()), float(out.max())
        print(f"  argmax={argmax} argmax_value={argmax_value:.4f}")
        print(f"  output range [{out_min:.4f}, {out_max:.4f}]")

    return 0


if __name__ == "__main__":
    sys.exit(main())
