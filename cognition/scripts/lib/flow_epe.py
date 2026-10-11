#!/usr/bin/env python3
"""KITTI Flow 2015 EPE scorer for the flow substrate-replacement bench.

Reads per-pair prediction JSON produced by `scripts/bench-flow.sh`:

    <predictions>/<stem>.json
      {
        "flow": {
          "width": W, "height": H,
          "data_base64": "<W*H*8 bytes, row-major (dx, dy) f32 LE>"
        }
      }

Loads the KITTI reference flow from
`<kitti-flow_occ>/<stem>_10.png` — KITTI uses 16-bit PNG channels
per the official devkit:

    flow_x = ((int)png_r - 2^15) / 64.0
    flow_y = ((int)png_g - 2^15) / 64.0
    valid  = png_b > 0

EPE_i = ||predicted_i - gt_i||_2 (per-pixel L2 norm of the
difference vector), averaged over the valid mask.

Depends on numpy + PIL for image-scale reductions; skips cleanly
when either is missing.

Usage:
    python3 flow_epe.py <predictions-dir> <flow_occ-dir>
"""
from __future__ import annotations

import base64
import json
import struct
import sys
from pathlib import Path


def load_kitti_flow(path: Path):
    """Return (flow_x, flow_y, valid) numpy arrays."""
    try:
        import numpy as np
        from PIL import Image
    except ImportError:
        return None
    raw = np.array(Image.open(str(path))).astype("float32")
    if raw.ndim != 3 or raw.shape[2] < 3:
        return None
    flow_x = (raw[:, :, 0] - 2 ** 15) / 64.0
    flow_y = (raw[:, :, 1] - 2 ** 15) / 64.0
    valid = raw[:, :, 2] > 0
    return flow_x, flow_y, valid


def decode_prediction(pj: dict):
    """Return (width, height, flow_x, flow_y) numpy arrays."""
    try:
        import numpy as np
    except ImportError:
        return None
    d = pj["flow"]
    w = int(d["width"])
    h = int(d["height"])
    raw = base64.b64decode(d["data_base64"])
    if len(raw) != w * h * 8:
        return None
    fmt = f"<{w * h * 2}f"
    values = struct.unpack(fmt, raw)
    arr = np.array(values, dtype="float32").reshape(h, w, 2)
    return w, h, arr[:, :, 0], arr[:, :, 1]


def main(argv: list[str]) -> int:
    if len(argv) < 3:
        print(
            "usage: flow_epe.py <predictions-dir> <flow_occ-dir>",
            file=sys.stderr,
        )
        return 2
    try:
        import numpy as np  # noqa: F401
        from PIL import Image  # noqa: F401
    except ImportError:
        print("SKIP: numpy + Pillow are required for EPE scoring", file=sys.stderr)
        return 0

    import numpy as np

    pred_dir = Path(argv[1])
    ref_dir = Path(argv[2])

    total_sq_err = 0.0
    total_pixels = 0
    per_pair: list[tuple[str, float, int]] = []

    for pred_path in sorted(pred_dir.glob("*.json")):
        pj = json.loads(pred_path.read_text())
        dec = decode_prediction(pj)
        if dec is None:
            continue
        w, h, pfx, pfy = dec

        ref_path = ref_dir / f"{pred_path.stem}_10.png"
        if not ref_path.exists():
            continue
        gt = load_kitti_flow(ref_path)
        if gt is None:
            continue
        gfx, gfy, valid = gt
        if gfx.shape != pfx.shape:
            gh, gw = gfx.shape
            ys = np.linspace(0, h - 1, gh).round().astype(int)
            xs = np.linspace(0, w - 1, gw).round().astype(int)
            pfx = pfx[ys[:, None], xs[None, :]]
            pfy = pfy[ys[:, None], xs[None, :]]

        if not valid.any():
            continue
        dx = (pfx - gfx)[valid]
        dy = (pfy - gfy)[valid]
        epe_i = np.sqrt(dx * dx + dy * dy)
        pair_epe = float(epe_i.mean())
        n = int(valid.sum())
        per_pair.append((pred_path.stem, pair_epe, n))
        total_sq_err += float(epe_i.sum())
        total_pixels += n

    if total_pixels == 0:
        print("no pixels scored — check that predictions + references overlap")
        return 1

    overall_epe = total_sq_err / total_pixels
    print(f"{'pair':<20} {'EPE (px)':>10} {'valid px':>10}")
    print("-" * 44)
    for stem, epe, n in per_pair[:20]:
        print(f"{stem:<20} {epe:>10.4f} {n:>10}")
    if len(per_pair) > 20:
        print(f"... ({len(per_pair) - 20} more)")
    print("-" * 44)
    print(f"{'overall':<20} {overall_epe:>10.4f} {total_pixels:>10}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
