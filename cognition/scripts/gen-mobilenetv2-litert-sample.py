#!/usr/bin/env python3
"""Generate a LiteRT-preprocessed MobileNetV2 sample tensor.

Backlog item: Real-image + LiteRT-preprocessed sample fixture — would
flip the Path A `wasi-nn` image-classify smoke's argmax to 795
("shopping basket") when the input is a real photo of that class.

Output shape + dtype
--------------------
- NHWC, float32, `[1, 224, 224, 3]` (1×224×224×3 = 150 528 floats →
  602 112 bytes).
- LiteRT's Google-hosted MobileNetV2 fixed_shape variant expects
  `input = (uint8_pixel / 127.5) - 1.0` — that's the exact convention
  the model was trained on and the one baked into the tflite graph's
  input tensor metadata.
- Byte order is little-endian (native on x86 / Apple Silicon).

Why the fixture matters
-----------------------
The Path A smoke currently loads a bytes-per-pixel-value blob and the
tflite input tensor multiplies by 127.5 → treats it as ~0.  With a
properly preprocessed real image, MobileNetV2 gives its correct top-1
prediction — argmax 795 for a shopping-basket photo (see ImageNet
class 795: "shopping_basket").

Dependencies
------------
- Pillow (`pip install Pillow`)
- numpy (`pip install numpy`)
- One of:
   * A local .jpg / .png passed with --input <path>, OR
   * urllib (stdlib) fetching the default sample URL below.

Usage
-----
    python3 scripts/gen-mobilenetv2-litert-sample.py \
        --input /path/to/shopping-basket.jpg \
        --output crates/warm-classify-litert-actor/fixtures/mobilenetv2_sample_litert.bin

The default output path lands under crates/warm-classify-litert-actor
so the Path A actor picks it up without further wiring.
"""

from __future__ import annotations

import argparse
import io
import struct
import sys
import urllib.request
from pathlib import Path

# Default output — same directory the actor loads from.  Callers can
# override with --output; the parent directory MUST already exist.
DEFAULT_OUTPUT = Path(
    "crates/warm-classify-litert-actor/fixtures/mobilenetv2_sample_litert.bin"
)

# Public-domain fallback: a Wikimedia Commons image of a shopping
# basket that MobileNetV2 correctly classifies to ImageNet class 795.
# Only fetched when --input is NOT provided.
FALLBACK_URL = (
    "https://upload.wikimedia.org/wikipedia/commons/thumb/9/9c/"
    "Aldi_shopping_basket_in_Merthyr_Tydfil.jpg/640px-"
    "Aldi_shopping_basket_in_Merthyr_Tydfil.jpg"
)


def load_image_bytes(path_or_none: str | None) -> bytes:
    if path_or_none:
        p = Path(path_or_none)
        if not p.is_file():
            raise SystemExit(
                f"--input {path_or_none} does not exist or is not a regular file"
            )
        return p.read_bytes()
    print(f"fetching fallback image from {FALLBACK_URL}", file=sys.stderr)
    req = urllib.request.Request(
        FALLBACK_URL,
        headers={
            "User-Agent": (
                "cognition-fixture-gen/0.1 (+https://github.com/tegmentum/cognition)"
            )
        },
    )
    with urllib.request.urlopen(req, timeout=30) as resp:
        return resp.read()


def synthetic_image_bytes() -> bytes:
    """Deterministic gradient PNG used by --synthetic.

    Not a real photo of anything MobileNetV2 would classify with high
    confidence, but exercises the full preprocessing path so a CI
    smoke can regenerate the .bin file without any network or user
    input.  The pixel-value distribution spans the full [0, 255]
    range so downstream [-1, +1] scaling sees a wide input.
    """
    try:
        from PIL import Image  # type: ignore
    except ImportError as e:
        raise SystemExit("Pillow is required for --synthetic") from e
    # 256x256 gradient: R = x, G = y, B = (x+y)/2.
    img = Image.new("RGB", (256, 256))
    px = img.load()
    for y in range(256):
        for x in range(256):
            px[x, y] = (x, y, (x + y) // 2)
    buf = io.BytesIO()
    img.save(buf, format="PNG")
    return buf.getvalue()


def preprocess(img_bytes: bytes) -> bytes:
    """LiteRT MobileNetV2 preprocessing: resize 224x224, [-1, 1] scale."""
    try:
        from PIL import Image  # type: ignore
    except ImportError as e:
        raise SystemExit(
            "Pillow is required: `pip install Pillow` (also numpy)"
        ) from e
    try:
        import numpy as np  # type: ignore
    except ImportError as e:
        raise SystemExit("numpy is required: `pip install numpy`") from e

    img = Image.open(io.BytesIO(img_bytes)).convert("RGB")
    # LiteRT MobileNetV2 uses bilinear resize with antialias; the
    # 224x224 shape is baked into the tflite graph.
    img = img.resize((224, 224), resample=Image.BILINEAR)
    arr = np.asarray(img, dtype=np.float32)  # HWC uint8→float32
    assert arr.shape == (224, 224, 3), f"unexpected shape {arr.shape}"
    # (pixel / 127.5) - 1.0  — MobileNetV2 canonical scaling.
    arr = arr / 127.5 - 1.0
    # NHWC with batch=1.
    arr = arr[np.newaxis, ...]
    assert arr.shape == (1, 224, 224, 3)
    return arr.astype(np.float32).tobytes(order="C")


def main() -> None:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument(
        "--input",
        help="Path to a .jpg / .png; if omitted, fetches a public-domain fallback",
        default=None,
    )
    ap.add_argument(
        "--output",
        default=str(DEFAULT_OUTPUT),
        help=f"Output .bin path (default: {DEFAULT_OUTPUT})",
    )
    ap.add_argument(
        "--dry-run",
        action="store_true",
        help="Preprocess + report checksum without writing the .bin file",
    )
    ap.add_argument(
        "--synthetic",
        action="store_true",
        help="Skip fetching / --input and use a deterministic gradient",
    )
    args = ap.parse_args()

    if args.synthetic:
        img_bytes = synthetic_image_bytes()
    else:
        img_bytes = load_image_bytes(args.input)
    tensor_bytes = preprocess(img_bytes)
    assert len(tensor_bytes) == 1 * 224 * 224 * 3 * 4, len(tensor_bytes)

    # sha256 for the log.
    import hashlib

    digest = hashlib.sha256(tensor_bytes).hexdigest()
    print(f"tensor bytes: {len(tensor_bytes)} (sha256:{digest})", file=sys.stderr)

    if args.dry_run:
        print(
            "dry-run: not writing output.  Rerun without --dry-run to persist.",
            file=sys.stderr,
        )
        return

    out = Path(args.output)
    if not out.parent.exists():
        raise SystemExit(
            f"output parent directory does not exist: {out.parent} — "
            f"create it before running (mkdir -p)"
        )
    out.write_bytes(tensor_bytes)
    print(f"wrote {out}", file=sys.stderr)

    # Sanity: readback first and last floats so the caller can eyeball
    # the [-1, 1] range.
    first_f, = struct.unpack("<f", tensor_bytes[:4])
    last_f, = struct.unpack("<f", tensor_bytes[-4:])
    print(
        f"first float = {first_f:+.4f}, last float = {last_f:+.4f} "
        f"(expected in [-1.0, +1.0])",
        file=sys.stderr,
    )


if __name__ == "__main__":
    main()
