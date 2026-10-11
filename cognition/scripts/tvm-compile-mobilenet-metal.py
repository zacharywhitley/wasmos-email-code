#!/usr/bin/env python3
"""Spike: compile MobileNetV2 through TVM Relax for Apple Metal target.

Sibling of `tvm-compile-mobilenet.py` — same MobileNetV2 ONNX, same
sample fixture, same TVM 0.25 Relax pipeline. Only difference is the
target: `Target({"kind": "metal"}, host={"kind": "llvm", "mtriple":
"arm64-apple-darwin"})`. Loading + inference exercised through TVM's
Relax VirtualMachine on `tvm.metal(0)`.

Correctness caveat: TVM 0.25 has a known Metal codegen bug on
WaveNet-style residual coupling + gated tanh*sigmoid graphs (see
`docs/tvm-metal-codegen-bug-repro/`, upstream apache/tvm#20157).
MobileNetV2's graph is Conv + BN + ReLU6 + inverted residuals — a
different topology — so the bug MAY NOT trigger here. This script
verifies against argmax=470, argmax_value=15205.5078 (the LLVM /
ORT gold for this fixture); a mismatch means either the bug affects
MobileNet too or codegen produced silently-wrong output.

Usage:
    python3 tvm-compile-mobilenet-metal.py <input.onnx> <output.so>
       [--sample <sample.bin>]

Emits a per-inference summary and (on --sample) an argmax + value
readout comparable to the llvm-target run.
"""

from __future__ import annotations
import argparse
import sys
import time
from pathlib import Path

import numpy as np
import onnx
import tvm
from tvm import relax
from tvm.relax.frontend.onnx import from_onnx


# Gold from the ORT / ort-wasi-nn / tvm-mobilenet (llvm) row of the
# cross-runtime aggregator.
GOLD_ARGMAX = 470
GOLD_ARGMAX_VALUE = 15205.5078
ARGMAX_VALUE_TOL = 5e-4  # matches aggregator's ARGMAX_VALUE_TOLERANCE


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

    # Discover live input; pin dynamic dims to 1 (MobileNetV2 is [1,3,224,224]).
    input_name = None
    input_shape = None
    for inp in onnx_model.graph.input:
        if any(i.name == inp.name for i in onnx_model.graph.initializer):
            continue
        input_name = inp.name
        shape = []
        for d in inp.type.tensor_type.shape.dim:
            v = d.dim_value if d.dim_value > 0 else 1
            shape.append(v)
        input_shape = tuple(shape)
        print(f"input: name={inp.name} shape={input_shape}")

    if input_name is None:
        print("ERR: no live input in model", file=sys.stderr)
        return 1

    print("relax.frontend.onnx.from_onnx ...")
    t0 = time.perf_counter()
    mod = from_onnx(onnx_model, keep_params_in_input=False)
    print(f"  frontend: {(time.perf_counter() - t0) * 1000:.1f} ms")

    # Metal target with LLVM (arm64-apple-darwin) host — same shape as
    # the Metal codegen bug repro uses. `tvm.compile` handles the
    # host-plus-device split internally.
    target = tvm.target.Target(
        {"kind": "metal"},
        host={"kind": "llvm", "mtriple": "arm64-apple-darwin"},
    )
    print(f"target: {target}")

    print("tvm.compile ...")
    t0 = time.perf_counter()
    ex = tvm.compile(mod, target)
    print(f"  build: {(time.perf_counter() - t0) * 1000:.1f} ms")

    args.out_so.parent.mkdir(parents=True, exist_ok=True)
    ex.export_library(str(args.out_so))
    print(f"exported: {args.out_so} ({args.out_so.stat().st_size} bytes)")

    # Verification: reload the compiled module and run through the Metal VM.
    print("verifying with TVM VirtualMachine on metal(0) ...")
    dev = tvm.metal(0)
    vm = relax.VirtualMachine(tvm.runtime.load_module(str(args.out_so)), dev)

    if args.sample and args.sample.exists():
        sample_bytes = args.sample.read_bytes()
        sample = np.frombuffer(sample_bytes, dtype=np.float32).reshape(input_shape)
    else:
        n = int(np.prod(input_shape))
        sample = np.array([0.5 + 0.25 * (i % 4) for i in range(n)], dtype=np.float32).reshape(input_shape)

    def _numpy_to_tvm(arr, dev):
        t = tvm.runtime.empty(arr.shape, str(arr.dtype), dev)
        t.copyfrom(arr)
        return t

    x = _numpy_to_tvm(sample, dev)
    # Cold inference — includes Metal shader compile + device queue prime.
    t0 = time.perf_counter()
    out = vm["main"](x)
    dev.sync()
    out_np = out.numpy() if hasattr(out, "numpy") else np.asarray(out)
    cold_ms = (time.perf_counter() - t0) * 1000
    print(f"cold inference: {cold_ms:.2f} ms output_shape={out_np.shape}")

    argmax = int(np.argmax(out_np))
    argmax_value = float(out_np.flatten()[argmax])
    print(f"argmax={argmax} argmax_value={argmax_value:.4f}")
    ax_ok = "OK" if argmax == GOLD_ARGMAX else f"MISMATCH (gold={GOLD_ARGMAX})"
    axv_ok = (
        "OK"
        if abs(argmax_value - GOLD_ARGMAX_VALUE) <= ARGMAX_VALUE_TOL
        else f"MISMATCH (gold={GOLD_ARGMAX_VALUE}, tol={ARGMAX_VALUE_TOL})"
    )
    print(f"CORRECTNESS: argmax={ax_ok}  argmax_value={axv_ok}")

    # 5 warm runs — median is the reported figure.
    warm = []
    for i in range(5):
        t0 = time.perf_counter()
        out = vm["main"](x)
        dev.sync()
        _ = out.numpy() if hasattr(out, "numpy") else np.asarray(out)
        dt = (time.perf_counter() - t0) * 1000
        warm.append(dt)
        print(f"warm[{i}] inference_ms={dt:.2f}")

    warm_sorted = sorted(warm)
    warm_median = warm_sorted[len(warm_sorted) // 2]
    warm_min = warm_sorted[0]
    print(
        f"SUMMARY inference_median_ms={warm_median:.2f} inference_min_ms={warm_min:.2f} "
        f"cold_inference_ms={cold_ms:.2f} argmax={argmax} argmax_value={argmax_value:.4f}"
    )

    # Non-zero exit if correctness fails, so the bench wrapper can SKIP.
    if argmax != GOLD_ARGMAX or abs(argmax_value - GOLD_ARGMAX_VALUE) > ARGMAX_VALUE_TOL:
        print("FAIL: Metal-target output disagrees with LLVM/ORT gold", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
