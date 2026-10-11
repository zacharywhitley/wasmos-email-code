#!/usr/bin/env python3
"""Characterize the M9 shape-agnostic decoder boundary artifact.

The M9 shape-agnostic bundle path zero-pads `z_p` up to the compiled
`frame_count`, runs the decoder, and truncates the waveform back to
`actual_frames * hop`. The decoder's four ConvTranspose stages convolve
over the padded tail, and their support reaches back across the
`actual_frames` boundary — so a few output samples immediately before
`actual_frames * hop` include contributions from the zero-padded z_p
region. Nano sees max abs 21 on int16 for the M5 sentence; micro sees
120. This script isolates and localizes that artifact.

## Experiments

Run the same synthetic z_p through:

  1. ORT decoder at its natural `actual_frames` shape (baseline).
  2. ORT decoder padded to compile-time frame_count (mirrors the M9
     shape-agnostic bridge exactly, minus TVM).
  3. TVM decoder at compile-time frame_count (the actual M9 path).

Truncate (2) and (3) to `actual_frames * hop` and diff against (1). If
the artifact is fundamental to convolving over zero-padded z_p — not
TVM-specific — (2) and (3) will both show a large-diff cluster in the
final window; if it's TVM-specific, only (3) will.

For "which ConvTranspose stage dominates", the script also loads a
decoder ONNX rewritten to expose each `ConvTranspose_output_0` as a
graph output, then diffs (padded, truncated) vs. (natural) at each
stage. The stage whose diff-tail first exceeds a noise floor is the
one propagating the padded-tail contamination forward.

## Usage

    python analyze_boundary.py \\
        --model-dir $INFLECT_TTS_ROOT/inference-nodejs/models/micro \\
        --tvm-dir $INFLECT_TTS_ROOT/inference-nodejs/models/micro-tvm \\
        --frames 304 \\
        --stage-breakdown

Defaults target micro. Omit `--tvm-dir` to run ORT-only (experiments
1 and 2). `--stage-breakdown` requires `onnx` to rewrite the decoder.

Output: JSON summary to stdout, optional `--csv` for per-bin diffs.
"""

from __future__ import annotations

import argparse
import json
import os
import sys
import tempfile
from pathlib import Path

import numpy as np
import onnx
import onnxruntime as ort


CONVTRANSPOSE_NODE_NAMES = [
    "/dec/ups.0/ConvTranspose",
    "/dec/ups.1/ConvTranspose",
    "/dec/ups.2/ConvTranspose",
    "/dec/ups.3/ConvTranspose",
]


def parse_args() -> argparse.Namespace:
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    p.add_argument("--model-dir", required=True, type=Path,
                   help="ONNX model dir (contains decoder.onnx, config.json)")
    p.add_argument("--tvm-dir", type=Path, default=None,
                   help="TVM bundle dir (contains decoder.so, graph-io.json)")
    p.add_argument("--frames", type=int, default=304,
                   help="Natural (unpadded) frame count. 304 matches the M5 "
                        "sentence for both nano and micro at seed=7.")
    p.add_argument("--pad-to", type=int, default=None,
                   help="Compile-time frame_count. Reads from tvm-dir's "
                        "graph-io.json when tvm-dir is given, else 1024.")
    p.add_argument("--seed", type=int, default=7,
                   help="RNG seed for the synthetic z_p.")
    p.add_argument("--variation", type=float, default=0.667,
                   help="Amplitude scale for synthetic z_p (matches the "
                        "SpeechRequest default in inflect-component).")
    p.add_argument("--csv", type=Path, default=None,
                   help="Write per-sample diff (padded ORT vs natural ORT) "
                        "to this CSV for offline plotting.")
    p.add_argument("--stage-breakdown", action="store_true",
                   help="Rewrite decoder ONNX to expose ConvTranspose "
                        "intermediates and characterize which stage first "
                        "propagates the padded-tail contamination.")
    return p.parse_args()


def load_channels(model_dir: Path) -> int:
    cfg = json.loads((model_dir / "config.json").read_text())
    return int(cfg["model"]["inter_channels"])


def synthesize_inputs(channels: int, actual_frames: int, pad_to: int,
                      seed: int, variation: float):
    """Return (z_p_natural, z_p_padded, y_mask_natural, y_mask_padded).

    z_p is drawn from N(0, 1) * variation. Realistic amplitude range;
    the exact numbers don't need to be pipeline-bit-exact — the
    boundary artifact is a property of the convolution kernel and the
    zero-tail input, not of any particular sample values."""
    rng = np.random.default_rng(seed)
    z_p_natural = (rng.standard_normal((1, channels, actual_frames))
                   .astype(np.float32) * variation)
    z_p_padded = np.zeros((1, channels, pad_to), dtype=np.float32)
    z_p_padded[..., :actual_frames] = z_p_natural

    y_mask_natural = np.ones((1, 1, actual_frames), dtype=np.float32)
    y_mask_padded = np.zeros((1, 1, pad_to), dtype=np.float32)
    y_mask_padded[..., :actual_frames] = 1.0

    return z_p_natural, z_p_padded, y_mask_natural, y_mask_padded


def run_ort(session: ort.InferenceSession, z_p: np.ndarray,
            y_mask: np.ndarray) -> np.ndarray:
    outputs = session.run(None, {"z_p": z_p, "y_mask": y_mask})
    return outputs[0]


def to_i16(wf: np.ndarray, max_wav: float = 32768.0) -> np.ndarray:
    """Match the WAV-writing quantization the guest performs."""
    clipped = np.clip(wf, -1.0, 1.0)
    return (clipped * max_wav).astype(np.int32).clip(-32768, 32767).astype(np.int16)


def bin_diffs(diff: np.ndarray, bins: int = 10) -> list[dict]:
    """Split |diff| into `bins` contiguous windows; report per-bin
    max-abs and count of |Δ| > 4 (the strict M4/M5 tolerance)."""
    absd = np.abs(diff)
    n = len(absd)
    edges = np.linspace(0, n, bins + 1, dtype=int)
    rows = []
    for i in range(bins):
        lo, hi = edges[i], edges[i + 1]
        seg = absd[lo:hi]
        rows.append({
            "bin": i,
            "start": int(lo),
            "end": int(hi),
            "count": int(len(seg)),
            "max_abs": int(seg.max()) if len(seg) else 0,
            "diffs_gt_4": int((seg > 4).sum()),
            "diffs_gt_30": int((seg > 30).sum()),
        })
    return rows


def rewrite_decoder_expose_stages(decoder_onnx: Path, out_path: Path) -> None:
    """Emit a decoder ONNX with the four ConvTranspose outputs added
    as model outputs. Non-destructive: original graph node list is
    unchanged; we only append to graph.output."""
    m = onnx.load(str(decoder_onnx))
    existing = {o.name for o in m.graph.output}
    for node in m.graph.node:
        if node.op_type != "ConvTranspose":
            continue
        if node.name not in CONVTRANSPOSE_NODE_NAMES:
            continue
        out_name = node.output[0]
        if out_name in existing:
            continue
        # Elem type float32 = 1; leave shape blank (dynamic).
        vi = onnx.helper.make_tensor_value_info(out_name, 1, None)
        m.graph.output.append(vi)
    onnx.save(m, str(out_path))


def characterize_stage_contributions(
    decoder_onnx: Path,
    channels: int,
    actual_frames: int,
    pad_to: int,
    seed: int,
    variation: float,
) -> list[dict]:
    """For each ConvTranspose stage, compare natural vs. padded ORT
    output truncated to the natural stage-length. Reports the
    fraction of the stage's own tail (last 10%) whose |Δ| exceeds
    the natural median-noise floor by 10x — i.e., where padded-tail
    contamination has started propagating into what should be
    identical values."""
    with tempfile.TemporaryDirectory() as tmp:
        rewritten = Path(tmp) / "decoder_stages.onnx"
        rewrite_decoder_expose_stages(decoder_onnx, rewritten)

        session = ort.InferenceSession(
            str(rewritten), providers=["CPUExecutionProvider"]
        )
        z_p_nat, z_p_pad, y_nat, y_pad = synthesize_inputs(
            channels, actual_frames, pad_to, seed, variation
        )
        out_nat = session.run(None, {"z_p": z_p_nat, "y_mask": y_nat})
        out_pad = session.run(None, {"z_p": z_p_pad, "y_mask": y_pad})
        # Output order: [waveform, ct0, ct1, ct2, ct3]
        stage_names = ["ups.0 (k=16,s=8)", "ups.1 (k=16,s=8)",
                       "ups.2 (k=4,s=2)", "ups.3 (k=4,s=2)"]
        rows = []
        for i, name in enumerate(stage_names):
            nat = out_nat[i + 1]
            pad = out_pad[i + 1]
            nat_frames = nat.shape[-1]
            pad_head = pad[..., :nat_frames]
            diff = np.abs(pad_head - nat)
            # Report per-decile of the stage's timeline
            n = diff.shape[-1]
            tail_start = int(n * 0.9)
            head = diff[..., :tail_start]
            tail = diff[..., tail_start:]
            rows.append({
                "stage": name,
                "frames": int(n),
                "channels": int(nat.shape[1]),
                "head_max_abs": float(head.max()),
                "tail_max_abs": float(tail.max()),
                "tail_rms": float(np.sqrt((tail ** 2).mean())),
                "head_rms": float(np.sqrt((head ** 2).mean())),
                "tail_gt_head_ratio": (
                    float(tail.max() / (head.max() + 1e-12))
                ),
            })
        return rows


def maybe_run_tvm(tvm_dir: Path, z_p_padded: np.ndarray,
                  y_mask_padded: np.ndarray):
    """Call the TVM VM directly (in-process). Returns None if the
    runtime can't load (e.g. no libtvm available in this Python)."""
    try:
        import tvm
        from tvm.relax import VirtualMachine
        from tvm.runtime import load_module
    except ImportError as e:
        print(f"# TVM not importable ({e}); skipping TVM leg", file=sys.stderr)
        return None
    so = tvm_dir / "decoder.so"
    if not so.exists():
        print(f"# no {so}; skipping TVM leg", file=sys.stderr)
        return None
    dev = tvm.cpu()
    lib = load_module(str(so))
    vm = VirtualMachine(lib, dev)
    def to_tvm(a):
        t = tvm.runtime.empty(a.shape, str(a.dtype), dev)
        t.copyfrom(a)
        return t
    result = vm["main"](to_tvm(z_p_padded), to_tvm(y_mask_padded))
    try:
        return result.numpy()
    except AttributeError:
        return result[0].numpy()


def main() -> int:
    args = parse_args()
    channels = load_channels(args.model_dir)

    pad_to = args.pad_to
    if pad_to is None and args.tvm_dir is not None:
        gio = json.loads((args.tvm_dir / "graph-io.json").read_text())
        pad_to = int(gio["decoder"]["inputs"][1]["shape"][-1])
    if pad_to is None:
        pad_to = 1024

    actual_frames = args.frames
    if actual_frames > pad_to:
        print(f"error: --frames {actual_frames} > pad_to {pad_to}", file=sys.stderr)
        return 1

    summary: dict = {
        "model_dir": str(args.model_dir),
        "tvm_dir": str(args.tvm_dir) if args.tvm_dir else None,
        "channels": channels,
        "actual_frames": actual_frames,
        "pad_to": pad_to,
    }

    z_p_nat, z_p_pad, y_nat, y_pad = synthesize_inputs(
        channels, actual_frames, pad_to, args.seed, args.variation
    )

    decoder_onnx = args.model_dir / "decoder.onnx"
    session = ort.InferenceSession(
        str(decoder_onnx), providers=["CPUExecutionProvider"]
    )

    wf_nat = run_ort(session, z_p_nat, y_nat)      # baseline
    wf_pad_ort = run_ort(session, z_p_pad, y_pad)  # ORT on padded

    hop = wf_nat.shape[-1] // actual_frames
    assert wf_nat.shape[-1] % actual_frames == 0
    actual_samples = actual_frames * hop
    summary["hop"] = int(hop)
    summary["actual_samples"] = int(actual_samples)

    wf_pad_ort_trunc = wf_pad_ort[..., :actual_samples]
    diff_ort_ort = wf_pad_ort_trunc.flatten() - wf_nat.flatten()
    summary["ort_padded_vs_ort_natural"] = {
        "max_abs_f32": float(np.abs(diff_ort_ort).max()),
        "rms_f32": float(np.sqrt((diff_ort_ort ** 2).mean())),
        "bins_i16": bin_diffs(
            to_i16(wf_pad_ort_trunc.flatten()).astype(np.int32)
            - to_i16(wf_nat.flatten()).astype(np.int32)
        ),
    }

    wf_tvm_trunc = None
    if args.tvm_dir:
        wf_tvm_pad = maybe_run_tvm(args.tvm_dir, z_p_pad, y_pad)
        if wf_tvm_pad is not None:
            wf_tvm_trunc = wf_tvm_pad[..., :actual_samples]
            diff_tvm = wf_tvm_trunc.flatten() - wf_nat.flatten()
            summary["tvm_padded_vs_ort_natural"] = {
                "max_abs_f32": float(np.abs(diff_tvm).max()),
                "rms_f32": float(np.sqrt((diff_tvm ** 2).mean())),
                "bins_i16": bin_diffs(
                    to_i16(wf_tvm_trunc.flatten()).astype(np.int32)
                    - to_i16(wf_nat.flatten()).astype(np.int32)
                ),
            }
            # Small residual TVM-vs-ORT diff at the head shows
            # numeric drift from different schedules; large tail diff
            # shows the padded-boundary artifact.
            diff_tvm_ort = wf_tvm_trunc.flatten() - wf_pad_ort_trunc.flatten()
            summary["tvm_padded_vs_ort_padded"] = {
                "max_abs_f32": float(np.abs(diff_tvm_ort).max()),
                "rms_f32": float(np.sqrt((diff_tvm_ort ** 2).mean())),
            }

    if args.stage_breakdown:
        summary["convtranspose_stage_contributions"] = (
            characterize_stage_contributions(
                decoder_onnx, channels, actual_frames, pad_to,
                args.seed, args.variation
            )
        )

    if args.csv:
        with open(args.csv, "w") as f:
            f.write("sample,ort_padded_minus_ort_natural_i16,")
            f.write("tvm_padded_minus_ort_natural_i16\n")
            wf_nat_i16 = to_i16(wf_nat.flatten()).astype(np.int32)
            ort_diff = (to_i16(wf_pad_ort_trunc.flatten()).astype(np.int32)
                        - wf_nat_i16)
            tvm_diff = None
            if wf_tvm_trunc is not None:
                tvm_diff = (to_i16(wf_tvm_trunc.flatten()).astype(np.int32)
                            - wf_nat_i16)
            for i in range(actual_samples):
                td = "" if tvm_diff is None else str(int(tvm_diff[i]))
                f.write(f"{i},{int(ort_diff[i])},{td}\n")

    json.dump(summary, sys.stdout, indent=2)
    sys.stdout.write("\n")
    return 0


if __name__ == "__main__":
    sys.exit(main())
