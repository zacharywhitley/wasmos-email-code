#!/usr/bin/env python3
"""NYUv2 depth-RMSE scorer for the depth substrate-replacement bench.

Reads per-image prediction JSON produced by `scripts/bench-depth.sh`:

    <predictions>/<image-stem>.json
      {
        "depth": {
          "width": W, "height": H,
          "scale": "meters" | "normalized" | "raw",
          "data_base64": "<W*H*4 bytes, row-major f32 LE>"
        }
      }

Loads the reference depth map from
`<nyuv2-depth-dir>/<image-stem>.{npy,png}` — .npy carries a float32
depth-in-meters matrix directly; .png uses NYUv2's 16-bit mm
convention (raw / 1000 = meters).  Computes RMSE against the
reference:

    RMSE = sqrt( mean_i (pred_i - gt_i)^2 )

with valid-mask (`gt > 0`) applied.  When the runner emits
`normalized` depth (0..1), computes per-image affine (scale +
shift) alignment against the reference before RMSE — the standard
monocular-depth reduction from Depth-Anything / MiDaS papers,
since those networks predict relative depth up to scale.

Depends on `numpy` (image-scale reductions of this shape aren't
tractable in pure Python at NYUv2 resolution).  Skips cleanly
when numpy isn't installed.

Usage:
    python3 depth_rmse.py <predictions-dir> <reference-dir> <scale>
"""
from __future__ import annotations

import base64
import json
import struct
import sys
from pathlib import Path


def load_reference(path: Path):
    """Load a reference depth map. Supports .npy and 16-bit PNG."""
    try:
        import numpy as np
    except ImportError:
        return None
    if path.suffix == ".npy":
        return np.load(str(path)).astype("float32")
    if path.suffix == ".png":
        try:
            from PIL import Image

            arr = np.array(Image.open(str(path))).astype("float32")
            # NYUv2 convention: 16-bit PNG with depth in millimeters.
            return arr / 1000.0
        except ImportError:
            return None
    return None


def decode_prediction(pred_json: dict):
    """Return (width, height, scale, flat_depth_f32)."""
    d = pred_json["depth"]
    w = int(d["width"])
    h = int(d["height"])
    scale = d.get("scale", "raw")
    raw = base64.b64decode(d["data_base64"])
    if len(raw) != w * h * 4:
        return None
    fmt = f"<{w * h}f"
    values = struct.unpack(fmt, raw)
    return w, h, scale, values


def main(argv: list[str]) -> int:
    if len(argv) < 4:
        print(
            "usage: depth_rmse.py <predictions-dir> <reference-dir> <scale>",
            file=sys.stderr,
        )
        return 2
    try:
        import numpy as np
    except ImportError:
        print("SKIP: numpy is required for depth RMSE scoring", file=sys.stderr)
        return 0

    pred_dir = Path(argv[1])
    ref_dir = Path(argv[2])
    expected_scale = argv[3]

    total_sq_err = 0.0
    total_pixels = 0
    per_image: list[tuple[str, float, int]] = []

    for pred_path in sorted(pred_dir.glob("*.json")):
        pj = json.loads(pred_path.read_text())
        dec = decode_prediction(pj)
        if dec is None:
            continue
        w, h, scale, values = dec
        pred = np.array(values, dtype="float32").reshape(h, w)

        ref_path = None
        for ext in (".npy", ".png"):
            candidate = ref_dir / (pred_path.stem + ext)
            if candidate.exists():
                ref_path = candidate
                break
        if ref_path is None:
            continue
        gt = load_reference(ref_path)
        if gt is None:
            continue
        # Common canvas — resize prediction to gt dimensions when
        # they disagree.  Uses np.interp on a grid for portability
        # (bilinear is idiomatic; nearest keeps deps lean).
        if gt.shape != pred.shape:
            gh, gw = gt.shape
            ys = np.linspace(0, h - 1, gh).round().astype(int)
            xs = np.linspace(0, w - 1, gw).round().astype(int)
            pred = pred[ys[:, None], xs[None, :]]

        mask = gt > 0
        if not mask.any():
            continue
        if expected_scale == "normalized" or scale == "normalized":
            # Affine-align prediction to gt on the valid mask —
            # standard reduction for scale-free depth outputs.
            p = pred[mask].ravel()
            g = gt[mask].ravel()
            # Least-squares [a, b] s.t. a*p + b ≈ g.
            A = np.stack([p, np.ones_like(p)], axis=1)
            (a, b), *_ = np.linalg.lstsq(A, g, rcond=None)
            pred = a * pred + b
        diff = (pred - gt)[mask]
        sq = float((diff * diff).sum())
        n = int(mask.sum())
        rmse = (sq / n) ** 0.5
        per_image.append((pred_path.stem, rmse, n))
        total_sq_err += sq
        total_pixels += n

    if total_pixels == 0:
        print("no pixels scored — check that predictions + references overlap")
        return 1

    overall_rmse = (total_sq_err / total_pixels) ** 0.5
    print(f"{'image':<24} {'RMSE (m)':>10} {'valid px':>10}")
    print("-" * 48)
    for stem, rmse, n in per_image[:20]:
        print(f"{stem:<24} {rmse:>10.4f} {n:>10}")
    if len(per_image) > 20:
        print(f"... ({len(per_image) - 20} more)")
    print("-" * 48)
    print(f"{'overall':<24} {overall_rmse:>10.4f} {total_pixels:>10}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
