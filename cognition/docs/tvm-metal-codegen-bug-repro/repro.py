#!/usr/bin/env python3
"""Minimum-subgraph reproducer for TVM 0.25 Metal codegen bug.

Loads ``minimum_repro_synthetic.onnx`` (174-node HiFi-GAN-style Relax
subgraph with synthetic N(0, 0.1) weights), compiles it with TVM to
LLVM and Metal targets, and compares the outputs.

Expected result on a broken TVM Metal codegen:
  LLVM  vs reference (expected_output_synthetic.f32): cosine == 1.0
  METAL vs reference:                                  cosine ~= 0.756
                                                       max_abs_delta ~= 4.05
                                                       RMS(delta) ~= 76% of oracle RMS

If the bug is fixed upstream, both should match the reference to within
float32 rounding tolerance (cosine >= 0.9999).

Usage
-----
  python3 repro.py                          # synthetic ONNX, fresh subprocesses (default)
  python3 repro.py --in-process             # compile both targets in one process
  python3 repro.py --model minimum_repro.onnx    # original trained-weight ONNX (internal)

The --in-process mode is instructive because on TVM 0.25 an even
smaller subgraph (170 nodes; see README) reproduces divergence when
Metal is compiled *after* another Metal target has been compiled in
the same process — evidence that at least part of what previous
investigations called compile-to-compile "non-determinism" is
in-process state carryover, not a random codegen phase.
"""
from __future__ import annotations

import argparse
import subprocess
import sys
import time
from pathlib import Path

import numpy as np

HERE = Path(__file__).resolve().parent

# Default: synthetic-weight ONNX (upstream-publishable).  The original
# minimum_repro.onnx (with trained proprietary weights) is kept
# alongside for internal reference — pass --model minimum_repro.onnx
# to use it.
DEFAULT_ONNX = HERE / "minimum_repro_synthetic.onnx"
DEFAULT_REF_F32 = HERE / "expected_output_synthetic.f32"
DEFAULT_REF_NPY = HERE / "expected_output_synthetic.npy"

# Output tensor shape declared by the extracted subgraph (in_layers.1 Conv).
OUT_SHAPE = (1, 144, 1024)  # flatten len = 147456


# --------------------------------------------------------------------
# Deterministic inputs — verbatim from the fork that ships this
# decoder (`wasi-nn-vits-smoke::build_z_p / build_y_mask`).
# --------------------------------------------------------------------
def build_z_p() -> np.ndarray:
    ch = np.arange(128, dtype=np.float32).reshape(-1, 1)
    f = np.arange(1024, dtype=np.float32).reshape(1, -1)
    return (np.sin(2 * np.pi * (ch * 3 + f) / 128) * 0.5).reshape(
        1, 128, 1024
    ).astype(np.float32)


def build_y_mask() -> np.ndarray:
    return np.ones((1, 1, 1024), dtype=np.float32)


def cosine(a: np.ndarray, b: np.ndarray) -> float:
    a = a.ravel().astype(np.float64)
    b = b.ravel().astype(np.float64)
    na, nb = float(np.linalg.norm(a)), float(np.linalg.norm(b))
    return 0.0 if (na == 0 or nb == 0) else float(np.dot(a, b) / (na * nb))


# --------------------------------------------------------------------
# Core compile + run.  Kept small so ``python3 repro.py llvm out.f32``
# can be invoked as a one-shot subprocess (see main()).
# --------------------------------------------------------------------
def compile_and_run(onnx_path: Path, target_kind: str) -> np.ndarray:
    import onnx
    import tvm
    from tvm import relax
    from tvm.relax.frontend.onnx import from_onnx

    model = onnx.load(str(onnx_path))
    mod = from_onnx(model, keep_params_in_input=False)

    if target_kind == "llvm":
        target = tvm.target.Target(
            {"kind": "llvm", "mtriple": "arm64-apple-darwin", "num-cores": 12}
        )
        dev = tvm.runtime.cpu()
    elif target_kind == "metal":
        target = tvm.target.Target(
            {"kind": "metal"},
            host={"kind": "llvm", "mtriple": "arm64-apple-darwin"},
        )
        dev = tvm.metal(0)
    else:
        raise ValueError(f"unsupported target: {target_kind}")

    t0 = time.perf_counter()
    ex = tvm.compile(mod, target)
    t_compile = time.perf_counter() - t0

    vm = relax.VirtualMachine(ex, dev)
    z_p = tvm.runtime.tensor(build_z_p(), device=dev)
    y_mask = tvm.runtime.tensor(build_y_mask(), device=dev)

    t0 = time.perf_counter()
    out = vm["main"](z_p, y_mask)
    dev.sync()
    t_run = time.perf_counter() - t0

    arr = out.numpy() if hasattr(out, "numpy") else out[0].numpy()
    y = np.ascontiguousarray(arr).astype(np.float32).ravel()
    print(
        f"[{target_kind}] compile={t_compile*1000:.0f} ms  "
        f"run={t_run*1000:.1f} ms  shape={y.shape}",
        flush=True,
    )
    return y


def report(y_llvm: np.ndarray, y_metal: np.ndarray, y_ref: np.ndarray) -> int:
    def line(tag: str, y: np.ndarray) -> tuple[float, float]:
        c = cosine(y_ref, y)
        md = float(np.max(np.abs(y_ref - y)))
        print(
            f"  {tag:6s} vs reference: cosine={c:.6f}  max_abs_delta={md:.4e}",
            flush=True,
        )
        return c, md

    print("\n=== correctness vs expected_output.f32 (LLVM oracle) ===", flush=True)
    _c_llvm, _ = line("LLVM", y_llvm)
    c_metal, _ = line("METAL", y_metal)
    print(
        f"  LLVM   vs METAL:      cosine={cosine(y_llvm, y_metal):.6f}",
        flush=True,
    )
    print(f"\nLLVM  first 8: {y_llvm[:8]}", flush=True)
    print(f"METAL first 8: {y_metal[:8]}", flush=True)

    # Bug is reproduced when Metal disagrees with LLVM.  We accept
    # 0.9999 as a generous per-fp32 tolerance; anything below that
    # means the codegen produced silently-wrong output.
    if c_metal < 0.9999:
        print(
            f"\n==> BUG REPRODUCED: Metal cosine {c_metal:.4f} < 0.9999",
            flush=True,
        )
        return 0
    print(
        f"\n==> Metal agrees with LLVM (cosine {c_metal:.6f}).  "
        "Either the bug is fixed upstream, or the process/target combo "
        "does not trigger it — see README §Reproducibility notes.",
        flush=True,
    )
    return 1


def load_reference(ref_f32: Path, ref_npy: Path) -> np.ndarray:
    if ref_f32.exists():
        return np.fromfile(ref_f32, dtype=np.float32)
    if ref_npy.exists():
        return np.load(ref_npy).astype(np.float32).ravel()
    raise FileNotFoundError(
        f"neither {ref_f32} nor {ref_npy} present"
    )


def isolated_run(onnx_path: Path, target_kind: str, out_path: Path) -> np.ndarray:
    """Spawn a fresh Python subprocess to run one target.  Deterministic
    fresh-proc behaviour is important — see README §Reproducibility."""
    r = subprocess.run(
        [
            sys.executable,
            str(Path(__file__).resolve()),
            "--single-target",
            target_kind,
            str(out_path),
            "--model",
            str(onnx_path),
        ],
        capture_output=True,
        text=True,
    )
    if r.stdout:
        print(r.stdout, end="", flush=True)
    if r.returncode != 0:
        print(r.stderr[-800:], file=sys.stderr, flush=True)
        raise RuntimeError(f"subprocess failed for {target_kind}")
    return np.fromfile(out_path, dtype=np.float32)


def main() -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "--model",
        type=Path,
        default=DEFAULT_ONNX,
        help=f"Path to the ONNX reproducer (default: {DEFAULT_ONNX.name})",
    )
    ap.add_argument(
        "--ref-f32",
        type=Path,
        default=None,
        help="Path to LLVM oracle reference (raw fp32).  Defaults to "
        "expected_output_synthetic.f32 if --model is default, else "
        "expected_output.f32 alongside the given model.",
    )
    ap.add_argument(
        "--in-process",
        action="store_true",
        help="Compile both LLVM and Metal in this process "
        "(reveals in-process state carryover; see README).",
    )
    ap.add_argument(
        "--single-target",
        nargs=2,
        metavar=("TARGET", "OUT_PATH"),
        help="Internal: compile + run one target, write raw f32 to OUT_PATH.",
    )
    args = ap.parse_args()

    onnx_path = args.model
    if args.ref_f32 is not None:
        ref_f32 = args.ref_f32
        ref_npy = ref_f32.with_suffix(".npy")
    elif onnx_path == DEFAULT_ONNX:
        ref_f32 = DEFAULT_REF_F32
        ref_npy = DEFAULT_REF_NPY
    else:
        # Sibling naming: minimum_repro.onnx -> expected_output.{f32,npy}
        stem = onnx_path.stem.replace("minimum_repro", "expected_output")
        ref_f32 = onnx_path.parent / f"{stem}.f32"
        ref_npy = onnx_path.parent / f"{stem}.npy"

    if args.single_target is not None:
        target, out = args.single_target
        y = compile_and_run(onnx_path, target)
        y.tofile(out)
        return 0

    y_ref = load_reference(ref_f32, ref_npy)

    if args.in_process:
        print("=== in-process mode: LLVM then Metal in this Python process ===", flush=True)
        y_llvm = compile_and_run(onnx_path, "llvm")
        y_metal = compile_and_run(onnx_path, "metal")
    else:
        print("=== fresh-subprocess mode: LLVM and Metal each in their own Python process ===", flush=True)
        import tempfile
        with tempfile.TemporaryDirectory() as td:
            tdp = Path(td)
            y_llvm = isolated_run(onnx_path, "llvm", tdp / "llvm.f32")
            y_metal = isolated_run(onnx_path, "metal", tdp / "metal.f32")

    return report(y_llvm, y_metal, y_ref)


if __name__ == "__main__":
    sys.exit(main())
