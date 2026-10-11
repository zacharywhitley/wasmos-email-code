#!/usr/bin/env python3
"""Spike: compile MobileNetV2 through TVM Relax for native llvm target.

Follows the same shape as `crates/inflect-tvm-kernel/scripts/tvm_compile.py`
but for MobileNet (much simpler graph — no VITS TTS quirks). Outputs
a native `.so` we can then wire into a bench.

Usage:
    python3 tvm_compile_mobilenet.py <input.onnx> <output.so>

Verifies by running one inference against a deterministic sample.
Gold argmax is captured for whichever fixture is fed.
"""

from __future__ import annotations
import argparse
import json
import sys
import time
from pathlib import Path

import numpy as np
import onnx
import tvm
from tvm import relax
from tvm.relax.frontend.onnx import from_onnx


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("onnx", type=Path)
    p.add_argument("out_so", type=Path)
    p.add_argument("--sample", type=Path, help="raw f32 sample bytes for verification")
    args = p.parse_args()

    if not args.onnx.exists():
        print(f"ERR: {args.onnx} missing", file=sys.stderr)
        return 1

    print(f"loading {args.onnx}")
    onnx_model = onnx.load(str(args.onnx))

    # Pin input shape: MobileNetV2 is 1x3x224x224 fp32. Use the model's
    # own declared shape as the ground truth (fall back to 1x3x224x224
    # if the model uses dynamic dims).
    input_info = {}
    input_shape = None
    input_name = None
    for inp in onnx_model.graph.input:
        # Skip initializer-shadowed inputs.
        if any(i.name == inp.name for i in onnx_model.graph.initializer):
            continue
        input_name = inp.name
        shape = []
        for d in inp.type.tensor_type.shape.dim:
            v = d.dim_value if d.dim_value > 0 else 1  # pin dynamic dims to 1
            shape.append(v)
        input_shape = tuple(shape)
        input_info[inp.name] = (input_shape, "float32")
        print(f"input: name={inp.name} shape={input_shape}")

    if input_name is None:
        print("ERR: no live input in model", file=sys.stderr)
        return 1

    print("relax.frontend.onnx.from_onnx ...")
    t0 = time.perf_counter()
    # Skip shape_dict — cognition's own tvm_compile.py doesn't pass one either.
    # MobileNet's ONNX declares its input shape statically as [1, 3, 224, 224].
    mod = from_onnx(onnx_model, keep_params_in_input=False)
    print(f"  frontend: {(time.perf_counter() - t0) * 1000:.1f} ms")

    target = tvm.target.Target({"kind": "llvm", "mcpu": "apple-latest"})
    print(f"target: {target}")

    print("relax.build ...")
    t0 = time.perf_counter()
    with tvm.transform.PassContext(opt_level=3):
        ex = relax.build(mod, target=target)
    print(f"  build: {(time.perf_counter() - t0) * 1000:.1f} ms")

    args.out_so.parent.mkdir(parents=True, exist_ok=True)
    ex.export_library(str(args.out_so))
    print(f"exported: {args.out_so} ({args.out_so.stat().st_size} bytes)")

    # Verification: load + run one inference.
    print("verifying with TVM VirtualMachine ...")
    dev = tvm.runtime.cpu(0)
    vm = relax.VirtualMachine(tvm.runtime.load_module(str(args.out_so)), dev)

    if args.sample and args.sample.exists():
        sample_bytes = args.sample.read_bytes()
        sample = np.frombuffer(sample_bytes, dtype=np.float32).reshape(input_shape)
    else:
        # Same deterministic ramp the LiteRT + ExecuTorch native benches use.
        n = int(np.prod(input_shape))
        sample = np.array([0.5 + 0.25 * (i % 4) for i in range(n)], dtype=np.float32).reshape(input_shape)

    def _numpy_to_tvm(arr, dev):
        t = tvm.runtime.empty(arr.shape, str(arr.dtype), dev)
        t.copyfrom(arr)
        return t

    x = _numpy_to_tvm(sample, dev)
    t0 = time.perf_counter()
    out = vm["main"](x)
    dt = (time.perf_counter() - t0) * 1000
    out_np = out.numpy() if hasattr(out, "numpy") else np.asarray(out)
    print(f"first inference: {dt:.2f} ms output_shape={out_np.shape}")

    argmax = int(np.argmax(out_np))
    argmax_value = float(out_np.flatten()[argmax])
    print(f"argmax={argmax} argmax_value={argmax_value:.4f}")

    # Warm loop: 5 iterations for a stable per-inference cost read.
    warm = []
    for i in range(5):
        t0 = time.perf_counter()
        out = vm["main"](x)
        _ = out.numpy() if hasattr(out, "numpy") else np.asarray(out)
        dt = (time.perf_counter() - t0) * 1000
        warm.append(dt)
        print(f"warm[{i}] inference_ms={dt:.2f}")

    warm_sorted = sorted(warm)
    warm_median = warm_sorted[len(warm_sorted) // 2]
    warm_min = warm_sorted[0]
    print(f"SUMMARY inference_median_ms={warm_median:.2f} inference_min_ms={warm_min:.2f} argmax={argmax} argmax_value={argmax_value:.4f}")

    return 0


if __name__ == "__main__":
    sys.exit(main())
