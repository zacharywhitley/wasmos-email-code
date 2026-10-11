#!/usr/bin/env python3
"""Spike: compile MobileNetV2 ONNX through TVM Relax targeting webgpu +
wasm32-wasi host. Follows the same recipe as
`~/git/tegmentum/tvm-rt-wasm/test/compile_encoder_webgpu.py` but for
MobileNet (simpler graph — no VITS quirks).

Usage:
    python3 tvm_compile_mobilenet_webgpu.py <input.onnx> <output.tar>
"""

from __future__ import annotations
import argparse
import sys
import tarfile
from pathlib import Path

import numpy as np
import onnx
import tvm
from tvm import relax
from tvm.relax.frontend.onnx import from_onnx


def main() -> int:
    p = argparse.ArgumentParser()
    p.add_argument("onnx", type=Path)
    p.add_argument("out_tar", type=Path)
    args = p.parse_args()

    if not args.onnx.exists():
        print(f"ERR: {args.onnx} missing", file=sys.stderr)
        return 1

    print(f"loading {args.onnx}")
    onnx_model = onnx.load(str(args.onnx))
    print("frontend.onnx.from_onnx ...")
    mod = from_onnx(onnx_model, keep_params_in_input=False)

    # Same recipe as tvm-rt-wasm encoder_webgpu spike.
    host = {
        "kind": "llvm",
        "mtriple": "wasm32-wasi",
        "mattr": ["+simd128", "+bulk-memory"],
    }
    target_webgpu = tvm.target.Target("webgpu", host=host)
    print(f"target={target_webgpu}")

    # M13.7 system_lib_prefix patch — needed to prevent
    # _auto_attach_system_lib_prefix from clobbering our chosen prefix.
    from tvm.relax import vm_build
    _orig = vm_build._auto_attach_system_lib_prefix

    def _patched(tir_mod, target=None, system_lib=None):
        attrs = dict(tir_mod.attrs) if tir_mod.attrs else {}
        if "system_lib_prefix" in attrs:
            return tir_mod
        return _orig(tir_mod, target=target, system_lib=system_lib)

    vm_build._auto_attach_system_lib_prefix = _patched

    # Attach the system_lib_prefix attr so the compiled module can be
    # co-linked with a MobileNet-specific runtime loader.
    mod = mod.with_attr("system_lib_prefix", "mob_")

    print("relax.build ...")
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
