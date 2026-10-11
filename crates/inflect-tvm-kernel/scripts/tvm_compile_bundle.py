#!/usr/bin/env python3
"""Model-agnostic wrapper around `tvm_compile.py`.

Reads `inter_channels` from the model's `config.json` so the decoder's
`z_p` input pinning is right for both nano (inter_channels=128) and
micro (inter_channels=192). Milestone 9.7 (see
`docs/milestone-9.7-completion.md`) added this because the primary
`tvm_compile.py` hardcodes `[1, 128, frame_count]` for `z_p`, which is
correct for nano only; two parallel agents (autotuning + native-FFI)
are actively editing `tvm_compile.py` so we can't generalize the
constant there without a merge conflict.

Reuses `tvm_compile.compile_one` and `patch_encoder.patch` so the
compile pipeline (Range-limit rewrite, onnxsim, from_onnx,
tvm.compile, export_library, graph-io.json emission) is byte-for-byte
identical to the nano path — only the pinned dims differ.

## Usage

    python tvm_compile_bundle.py <onnx-model-dir> <out-dir> \\
        [--token-count N] [--frame-count N]

Same output layout as `tvm_compile.py`: `<out>/{encoder.so, decoder.so,
config.json, compile-info.json, graph-io.json, encoder.patched.onnx}`.
"""

from __future__ import annotations

import argparse
import json
import shutil
import sys
from pathlib import Path
from typing import Any

import tvm

# Same-directory sibling imports (mirrors what tvm_compile does).
sys.path.insert(0, str(Path(__file__).resolve().parent))
import patch_encoder  # noqa: E402
import tvm_compile  # noqa: E402


def compile_bundle(
    model_dir: Path, out_dir: Path, token_count: int, frame_count: int
) -> int:
    encoder_onnx = model_dir / "encoder.onnx"
    decoder_onnx = model_dir / "decoder.onnx"
    config_json = model_dir / "config.json"
    for req in (encoder_onnx, decoder_onnx, config_json):
        if not req.exists():
            print(f"missing input: {req}")
            return 2

    # Read inter_channels from config to shape the decoder z_p input.
    # Nano has 128, micro has 192. This is the whole reason this
    # wrapper exists; every other pinning is model-agnostic.
    cfg = json.loads(config_json.read_text())
    inter_channels = int(cfg["model"]["inter_channels"])
    print(f"[bundle] inter_channels from config.json: {inter_channels}")

    out_dir.mkdir(parents=True, exist_ok=True)

    target = tvm.target.Target("llvm")
    info: dict[str, Any] = {
        "tvm_version": tvm.__version__,
        "target": str(target),
        "inter_channels": inter_channels,
        "shape_pinning": {
            "encoder": {
                "tokens": [1, token_count],
                "lengths": [1],
                "length_scale": [],
            },
            "decoder": {
                "z_p": [1, inter_channels, frame_count],
                "y_mask": [1, 1, frame_count],
            },
        },
        "encoder_range_rewrite": {
            "token_count": token_count,
            "max_frame_count": frame_count,
            "bug": "apache/tvm#20064",
        },
        "graphs": {},
    }

    encoder_patched = out_dir / "encoder.patched.onnx"
    print(f"[encoder] range-limit rewrite -> {encoder_patched.name}")
    patch_encoder.patch(encoder_onnx, encoder_patched, token_count, frame_count)

    info["graphs"]["encoder"] = tvm_compile.compile_one(
        "encoder",
        encoder_patched,
        out_dir / "encoder.so",
        target,
        overwrite_input_shapes=info["shape_pinning"]["encoder"],
        keep_params_in_input=False,
    )

    info["graphs"]["decoder"] = tvm_compile.compile_one(
        "decoder",
        decoder_onnx,
        out_dir / "decoder.so",
        target,
        overwrite_input_shapes=info["shape_pinning"]["decoder"],
        keep_params_in_input=False,
    )

    shutil.copy(config_json, out_dir / "config.json")
    print(f"copied {config_json.name} to {out_dir / 'config.json'}")

    with (out_dir / "compile-info.json").open("w") as f:
        json.dump(info, f, indent=2)
    print(f"wrote {out_dir / 'compile-info.json'}")

    graph_io = {
        name: {
            "inputs": g["input_specs"] or [],
            "outputs": g["output_names"] or [],
        }
        for name, g in info["graphs"].items()
        if g["output_bytes"] is not None
    }
    with (out_dir / "graph-io.json").open("w") as f:
        json.dump(graph_io, f, indent=2)
    print(f"wrote {out_dir / 'graph-io.json'}")

    failed = [g for g, r in info["graphs"].items() if r["error"] is not None]
    if failed:
        print(f"NOTE: graph(s) failed: {failed}")
        return 1
    return 0


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("model_dir", type=Path)
    ap.add_argument("out_dir", type=Path)
    ap.add_argument(
        "--token-count",
        type=int,
        default=256,
        help="static token_count for encoder shape pinning (default 256)",
    )
    ap.add_argument(
        "--frame-count",
        type=int,
        default=1024,
        help="static frame_count for encoder+decoder shape pinning (default 1024)",
    )
    args = ap.parse_args()
    return compile_bundle(args.model_dir, args.out_dir, args.token_count, args.frame_count)


if __name__ == "__main__":
    sys.exit(main())
