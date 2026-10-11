#!/usr/bin/env python3
"""Compile LiteRT's MobileNetV2 .tflite through TVM Relax targeting
webgpu + wasm32-wasi host.

Sibling of `tvm-compile-mobilenet-webgpu.py` (which starts from the
ORT ONNX fixture); this variant starts from LiteRT's
`mobilenet_v2_1.0_224.tflite`.

## Path: TFLite → ONNX → TVM Relax (from_onnx) → WebGPU codegen

Routes via TFLite→ONNX bridge (tflite2onnx) because TVM Relax's own
`from_tflite` frontend fails at WebGPU codegen with a
scheduling error on group_conv2d_nhwc (verified 2026-08-28 with
TVM 0.25). The ONNX path is the same as the sibling ORT compile,
which is proven working via the tvm-mobilenet-webgpu-adopt row.

Numeric result preserves LiteRT's 1001-class head (background at 0)
+ NHWC input layout; downstream preprocessing still needs Google's
[-1, +1] normalization to match LiteRT-trained weights.

Prerequisites: `pip install tflite tflite2onnx`

Usage:
    python3 scripts/tvm-compile-litert-mobilenet-webgpu.py \\
        ~/git/cognition-models/mobilenet-v2-litert/mobilenet_v2_1.0_224.tflite \\
        ~/git/cognition-models/mobilenet-v2-litert-tvm-webgpu/mobilenet_v2_wasm.tar
"""

from __future__ import annotations
import argparse
import sys
import tarfile
from pathlib import Path

import tempfile

import onnx
import tvm
from tvm import relax
from tvm.relax.frontend.onnx import from_onnx


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("tflite", type=Path)
    p.add_argument("out_tar", type=Path)
    p.add_argument(
        "--onnx-intermediate",
        type=Path,
        default=None,
        help="path to write the intermediate ONNX file (default: temp)",
    )
    args = p.parse_args()

    if not args.tflite.exists():
        print(f"ERR: {args.tflite} missing", file=sys.stderr)
        return 1

    # Stage 1: TFLite → ONNX via tflite2onnx.
    onnx_path = args.onnx_intermediate or Path(
        tempfile.mkstemp(suffix=".onnx")[1]
    )
    print(f"stage 1: tflite2onnx {args.tflite} → {onnx_path}")
    import tflite2onnx

    tflite2onnx.convert(str(args.tflite), str(onnx_path))

    # Stage 2: ONNX → TVM Relax IR.
    print(f"stage 2: onnx.load + from_onnx ...")
    onnx_model = onnx.load(str(onnx_path))
    mod = from_onnx(onnx_model, keep_params_in_input=False)

    # Match the ORT sibling's `mob_` system_lib_prefix so the
    # emitted device code object gets `mob_devc.o` — the same name
    # scripts/tvm-mobilenet-webgpu-loader/build.sh expects.
    mod = mod.with_attr("system_lib_prefix", "mob_")

    # Same wasm+webgpu target combo the ONNX sibling uses.
    host = {
        "kind": "llvm",
        "mtriple": "wasm32-wasi",
        "mattr": ["+simd128", "+bulk-memory"],
    }
    target_webgpu = tvm.target.Target("webgpu", host=host)
    print(f"target={target_webgpu}")

    # M13.7 system_lib_prefix patch — same as the ONNX sibling.
    from tvm.relax import vm_build
    _orig = vm_build._auto_attach_system_lib_prefix

    def _patched(tir_mod, target=None, system_lib=None):
        attrs = dict(tir_mod.attrs) if tir_mod.attrs else {}
        if "system_lib_prefix" in attrs:
            return tir_mod
        return _orig(tir_mod, target=target, system_lib=system_lib)

    vm_build._auto_attach_system_lib_prefix = _patched

    ex = relax.build(mod, target_webgpu, system_lib=True)

    args.out_tar.parent.mkdir(parents=True, exist_ok=True)
    ex.export_library(str(args.out_tar))
    print(f"wrote {args.out_tar} ({args.out_tar.stat().st_size} B)")

    with tarfile.open(args.out_tar) as tf:
        names = tf.getnames()
    print(f"tar contents ({len(names)}):")
    for n in names:
        print(f"  {n}")

    return 0


if __name__ == "__main__":
    sys.exit(main())
