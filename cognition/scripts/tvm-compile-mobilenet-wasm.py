#!/usr/bin/env python3
"""Compile MobileNetV2 ONNX through TVM Relax targeting llvm-CPU + wasm32-wasi
host with `system_lib_prefix="mob_"`. Sibling of
`scripts/tvm-compile-mobilenet-webgpu.py` — same M13.7 system_lib_prefix
patch trick, same shape, but emits an llvm-CPU target so cognition's
`wasi:nn-tvm` satisfier can serve it under `execution-target::cpu`.

This is piece (a) of the four-piece tvm-wasi-nn-mobilenet stack. The
output `.tar` bundles TVM-compiled kernels (all under `mob_` prefix)
that the mobilenet variant of `tvm-runtime-component` — piece (b),
built with `TVM_MODEL_KERNELS_LIB=<derived-archive.a>
TVM_MODEL_VARIANT=mobilenet` — whole-archive-links at compose time. The
prefix routing lands via piece (c)'s `mobilenet_variant` cfg in
`crates/tvm-runtime-component/src/lib.rs::next_prefix_for_load`.

Usage:
    python3 scripts/tvm-compile-mobilenet-wasm.py <input.onnx> <output.tar>

Example:
    python3 scripts/tvm-compile-mobilenet-wasm.py \\
        ~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2.onnx \\
        ~/git/cognition-models/mobilenet-v2-tvm/mobilenet_v2_wasm.tar

## Downstream

The `.tar` is not consumed directly — the tvm-runtime-component build
script extracts kernel object files and links them via `--whole-archive`.
See `crates/tvm-runtime-component/scripts/build-vits-variant.sh` for the
current VITS-lane extraction recipe; a `build-mobilenet-variant.sh`
sibling will do the same for MobileNet once piece (b) lands.

## Why llvm, not webgpu

The webgpu variant already exists (`scripts/tvm-compile-mobilenet-webgpu.py`,
produces `mobilenet_v2.tar` at `~/git/cognition-models/mobilenet-v2-tvm-webgpu/`)
and drives cognition's TVM-webgpu MobileNet loader. This wasm-target
llvm-CPU variant is the analogue for the `wasi:nn-tvm-mobilenet` seam —
apples-to-apples with `ort-wasi-nn`, both CPU-target, both surfaced
through the wasi:nn adapter.
"""

from __future__ import annotations
import argparse
import sys
import tarfile
from pathlib import Path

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

    # llvm-CPU target + wasm32-wasi host. Same host triple pattern as
    # the webgpu sibling; different target device — llvm here means the
    # kernels compile to wasm32-wasi machine code rather than WGSL.
    target = tvm.target.Target({
        "kind": "llvm",
        "mtriple": "wasm32-wasi",
        "mattr": ["+simd128", "+bulk-memory"],
    })
    print(f"target={target}")

    # M13.7 system_lib_prefix patch — needed to prevent
    # _auto_attach_system_lib_prefix from clobbering our chosen prefix.
    # Same patch the webgpu sibling applies; the underlying TVM behavior
    # is target-independent.
    from tvm.relax import vm_build
    _orig = vm_build._auto_attach_system_lib_prefix

    def _patched(tir_mod, target=None, system_lib=None):
        attrs = dict(tir_mod.attrs) if tir_mod.attrs else {}
        if "system_lib_prefix" in attrs:
            return tir_mod
        return _orig(tir_mod, target=target, system_lib=system_lib)

    vm_build._auto_attach_system_lib_prefix = _patched

    # Attach the system_lib_prefix attr. `mob_` matches piece (c)'s
    # `next_prefix_for_load` mobilenet_variant arm — every kernel symbol
    # in the resulting archive is prefixed with `mob_` so it doesn't
    # collide with the VITS variant's `enc_` / `dec_` symbols if a
    # future build linked both.
    mod = mod.with_attr("system_lib_prefix", "mob_")

    print("relax.build ...")
    ex = relax.build(mod, target, system_lib=True)

    args.out_tar.parent.mkdir(parents=True, exist_ok=True)
    # TVM's `export_library` writes a gzipped tar by default. Cognition's
    # wasi-nn-tvm satisfier `dispatch_autodetect` peeks the POSIX ustar
    # magic at offset 257, which a gzip envelope hides. Write raw POSIX
    # tar so the smoke-consumer path (Autodetect → load_raw_tar) works
    # without a decompression detour. Downstream extractor
    # `build-mobilenet-variant.sh` handles either form via `tar -xf`.
    #
    # Route: `export_library` staging → collect the individual object
    # files → pack with Python's `tarfile` (PAX_FORMAT — same as the
    # rest of cognition's TVM lane) into `out_tar`.
    import tempfile
    import shutil

    with tempfile.TemporaryDirectory() as td:
        staging_tar = Path(td) / "raw.tar"
        ex.export_library(str(staging_tar))
        # staging_tar is gzipped; unpack into td, repack raw.
        with tarfile.open(staging_tar) as gz_tf:
            member_names = gz_tf.getnames()
            gz_tf.extractall(td)
        with tarfile.open(args.out_tar, "w", format=tarfile.PAX_FORMAT) as out_tf:
            for name in member_names:
                out_tf.add(Path(td) / name, arcname=name)
    print(f"wrote {args.out_tar} ({args.out_tar.stat().st_size} B) [uncompressed POSIX tar]")

    with tarfile.open(args.out_tar) as tf:
        names = tf.getnames()
    print(f"tar contents ({len(names)}):")
    for n in names:
        print(f"  {n}")

    return 0


if __name__ == "__main__":
    sys.exit(main())
