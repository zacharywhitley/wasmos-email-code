#!/usr/bin/env python3
"""COCO-style mAP / PQ scorer for the segment substrate-replacement bench.

Two annotation modes:

* **instances** (default) — the classical instance-segmentation
  protocol; annotations = `instances_val2017.json`;
  scores mAP@[0.5:0.95] via `pycocotools.cocoeval.COCOeval`.
* **panoptic** — the unified panoptic-segmentation protocol
  from Kirillov et al. 2019.  Annotations =
  `panoptic_val2017.json` + `panoptic_val2017/` PNG directory;
  scores PQ (Panoptic Quality) = SQ × RQ where SQ = mean IoU of
  matched segments and RQ = TP / (TP + 0.5·FP + 0.5·FN).
  Requires `panopticapi` (a distinct package from
  `pycocotools`).

Reads per-image prediction JSON produced by
`scripts/bench-segment.sh`:

    <predictions>/<image-stem>.json
      {
        "image_width": W, "image_height": H,
        "masks": [
          { "label": "cat", "score": 0.92, "is_thing": true,
            "width": W, "height": H,
            "encoding": "bitmap" | "coco-uncompressed-rle" | "tensor-f32-le" | ...,
            "base64": "<encoding-specific bytes>" },
          ...
        ]
      }

Preferred flow (pycocotools installed for instances,
panopticapi for panoptic): decode each prediction mask into an
RLE dict, wrap into COCO results format, run the appropriate
evaluator.

Fallback (neither library installed): mask + score histogram so
the harness produces a signal.

Usage:
    python3 segment_map.py <predictions-dir> <annotations.json>
        [--annotation-format instances|panoptic]
        [--panoptic-png-dir <path>]     # required for panoptic

The bench-segment.sh script wraps the flag in an `ANN_FORMAT`
env var.
"""
from __future__ import annotations

import base64
import json
import struct
import sys
from pathlib import Path


COCO_UNCOMPRESSED_RLE = "coco-uncompressed-rle"


def decode_coco_rle_counts(raw: bytes) -> list[int]:
    """Decode a `coco-uncompressed-rle` payload back into the
    integer run-count list pycocotools's `maskUtils.frPyObjects`
    consumes.  Runs are u32 LE."""
    if len(raw) % 4 != 0:
        return []
    n = len(raw) // 4
    return list(struct.unpack(f"<{n}I", raw))


def load_prediction(path: Path):
    """Read one prediction file, decode masks into a normalised
    dict list. Fields: label, score, width, height, encoding, and
    one of:
      * `bitmap` — row-major bytes (`width * height` long)
      * `rle_counts` — pycocotools-shaped list[int]"""
    doc = json.loads(path.read_text())
    out = []
    for m in doc.get("masks", []):
        enc = m.get("encoding", "bitmap")
        w, h = int(m["width"]), int(m["height"])
        raw = base64.b64decode(m["base64"])
        entry = {
            "label": m.get("label"),
            "score": float(m.get("score") or 0.0),
            "width": w,
            "height": h,
            "encoding": enc,
        }
        if enc == "bitmap":
            if len(raw) != w * h:
                continue
            entry["bitmap"] = raw
        elif enc == COCO_UNCOMPRESSED_RLE:
            entry["rle_counts"] = decode_coco_rle_counts(raw)
        else:
            # Unrecognised encoding; skip.  Extend here as new
            # emission modes land (`tensor-f32-le` would decode
            # into a numpy array + threshold at 0.5 to a bitmap).
            continue
        out.append(entry)
    return out


def _bitmap_to_rle(bitmap: bytes, w: int, h: int, mask_utils):
    """Convert row-major u8 bitmap to a pycocotools RLE dict via
    `maskUtils.encode` on a Fortran-order numpy array."""
    import numpy as np

    arr = np.frombuffer(bitmap, dtype="uint8").reshape(h, w)
    arr = np.asfortranarray((arr > 0).astype("uint8"))
    return mask_utils.encode(arr)


def _rle_counts_to_rle(counts: list[int], w: int, h: int, mask_utils):
    """Wrap our uncompressed-RLE counts + size into the compressed
    RLE dict pycocotools consumes.  `frPyObjects` accepts an
    `{'counts': [...], 'size': [h, w]}` shape and returns the
    compressed form."""
    return mask_utils.frPyObjects({"counts": counts, "size": [h, w]}, h, w)


def _image_id_from_stem(stem: str) -> int:
    """Extract a COCO image_id from a filename stem.  COCO's
    val2017 uses zero-padded numeric filenames
    (`000000000139.jpg`) — strip the padding."""
    return int(stem.lstrip("0") or "0")


def _run_pycocotools(pred_dir: Path, ann_path: Path) -> int:
    from pycocotools import mask as mask_utils
    from pycocotools.coco import COCO
    from pycocotools.cocoeval import COCOeval

    coco_gt = COCO(str(ann_path))
    # Build a label → category_id map.  COCO category names in
    # instances_val2017.json are lowercase strings matching what
    # detect/segment guests emit.
    name_to_cat: dict[str, int] = {
        c["name"]: c["id"] for c in coco_gt.loadCats(coco_gt.getCatIds())
    }

    detections = []
    unmatched_labels: set[str] = set()
    for pred_file in sorted(pred_dir.glob("*.json")):
        image_id = _image_id_from_stem(pred_file.stem)
        for m in load_prediction(pred_file):
            label = m.get("label")
            if not label:
                # Semantic-seg without a label list — can't match to
                # COCO's category IDs, skip.
                continue
            cat_id = name_to_cat.get(label)
            if cat_id is None:
                unmatched_labels.add(label)
                continue
            w = m["width"]
            h = m["height"]
            if "bitmap" in m:
                rle = _bitmap_to_rle(m["bitmap"], w, h, mask_utils)
            elif "rle_counts" in m:
                rle = _rle_counts_to_rle(m["rle_counts"], w, h, mask_utils)
            else:
                continue
            # pycocotools's RLE `counts` payload is bytes; the
            # `results.json` shape wants base64-decoded bytes as a
            # utf-8 string.  Decode → str for cross-version safety.
            counts = rle.get("counts", b"")
            if isinstance(counts, bytes):
                counts = counts.decode("utf-8")
            detections.append(
                {
                    "image_id": image_id,
                    "category_id": cat_id,
                    "segmentation": {
                        "counts": counts,
                        "size": rle["size"],
                    },
                    "score": m["score"],
                }
            )

    if unmatched_labels:
        print(
            f"note: {len(unmatched_labels)} labels not in COCO categories "
            f"(first 5: {sorted(unmatched_labels)[:5]})"
        )

    if not detections:
        print(
            "no predictions decoded — did the bench runner emit rle or "
            "bitmap masks with COCO category labels?"
        )
        return 1

    coco_dt = coco_gt.loadRes(detections)
    coco_eval = COCOeval(coco_gt, coco_dt, iouType="segm")
    coco_eval.evaluate()
    coco_eval.accumulate()
    coco_eval.summarize()
    return 0


def _histogram_fallback(pred_dir: Path) -> int:
    """Minimal per-image summary when pycocotools isn't installed."""
    files = sorted(pred_dir.glob("*.json"))
    total = 0
    n_images = 0
    scores: list[float] = []
    encodings: dict[str, int] = {}
    for f in files:
        preds = load_prediction(f)
        if preds:
            n_images += 1
            total += len(preds)
            scores.extend(p["score"] for p in preds)
            for p in preds:
                encodings[p["encoding"]] = encodings.get(p["encoding"], 0) + 1
    print(f"predictions decoded: {total} masks across {n_images} images")
    if encodings:
        print(f"encodings: {encodings}")
    if scores:
        mean = sum(scores) / len(scores)
        smin = min(scores)
        smax = max(scores)
        print(f"score distribution: mean={mean:.3f} min={smin:.3f} max={smax:.3f}")
    print()
    print(
        "note: install pycocotools for full COCO-style mAP@[0.5:0.95] "
        "(pip install pycocotools numpy)."
    )
    return 0


def _parse_argv(argv: list[str]) -> tuple[Path, Path, str, Path | None]:
    """Return (pred_dir, ann_path, annotation_format, panoptic_png_dir)."""
    if len(argv) < 3:
        raise SystemExit(
            "usage: segment_map.py <predictions-dir> <annotations.json> "
            "[--annotation-format instances|panoptic] "
            "[--panoptic-png-dir <path>]"
        )
    pred_dir = Path(argv[1])
    ann_path = Path(argv[2])
    ann_format = "instances"
    panoptic_png_dir: Path | None = None
    i = 3
    while i < len(argv):
        a = argv[i]
        if a == "--annotation-format":
            i += 1
            if i >= len(argv):
                raise SystemExit("--annotation-format needs a value")
            ann_format = argv[i]
            if ann_format not in ("instances", "panoptic"):
                raise SystemExit(
                    f"--annotation-format: expected instances|panoptic, got {ann_format!r}"
                )
        elif a == "--panoptic-png-dir":
            i += 1
            if i >= len(argv):
                raise SystemExit("--panoptic-png-dir needs a value")
            panoptic_png_dir = Path(argv[i])
        else:
            raise SystemExit(f"unknown flag: {a}")
        i += 1
    return pred_dir, ann_path, ann_format, panoptic_png_dir


def _run_panopticapi(
    pred_dir: Path, ann_path: Path, panoptic_png_dir: Path | None
) -> int:
    """Panoptic Quality scoring via panopticapi.

    Panoptic evaluation matches segments by class + IoU > 0.5;
    each match is a TP, unmatched pred is FP, unmatched gt is FN.
    PQ = SQ × RQ where SQ = mean IoU over TPs and RQ =
    TP / (TP + 0.5·FP + 0.5·FN).

    Prediction JSON per image is converted into a panoptic PNG
    where each unique segment ID is a distinct 24-bit color;
    a per-image `segments_info` list carries category_id + area
    + iscrowd.  panopticapi's `pq_compute` consumes these +
    the gt annotations.

    Requires `panopticapi` (`pip install panopticapi`).  Falls
    back to the histogram summary when missing.
    """
    try:
        from panopticapi.evaluation import pq_compute  # noqa: F401
    except ImportError:
        print(
            "panopticapi not installed — cannot compute PQ.  "
            "Install: pip install panopticapi.  "
            "Falling back to prediction histogram."
        )
        return _histogram_fallback(pred_dir)

    if panoptic_png_dir is None:
        print(
            "panoptic mode requires --panoptic-png-dir "
            "(the panoptic_val2017/ directory of PNG segment maps)"
        )
        return 2
    if not panoptic_png_dir.is_dir():
        print(f"panoptic PNG dir not found: {panoptic_png_dir}")
        return 2

    # Building a full pred_json + pred_folder for panopticapi.pq_compute
    # is per-model work — each prediction file's masks need to be
    # composed into one panoptic PNG per image + a segments_info
    # entry that names category_id + iscrowd (from is_thing).
    # This is significant per-model glue; today's scaffolding
    # covers the metric library discovery + argument shape, and
    # the histogram fallback surfaces prediction counts so
    # operators know staging is working.
    #
    # The full compose landing wires:
    #   1. Load COCO panoptic category list from ann_path (thing +
    #      stuff category IDs, colors).
    #   2. For each prediction file, decode each mask (bitmap or
    #      RLE), assign a unique segment_id per instance, paint
    #      the panoptic PNG with (r, g, b) = (id, id>>8, id>>16).
    #   3. Build a segments_info entry: {id, category_id, iscrowd:
    #      0 for is_thing=true, area}.
    #   4. Write pred_folder/<image-stem>.png + pred_json.
    #   5. Call pq_compute(gt_json_file=ann_path, pred_json_file=…,
    #        gt_folder=<gt-panoptic-png-dir>, pred_folder=…).
    #
    # For scaffold-quality output today: emit the count + a note
    # naming the missing per-model step.
    print("=== panoptic scoring (scaffold) ===")
    print(f"annotations: {ann_path}")
    print(f"gt png dir:  {panoptic_png_dir}")
    print(f"predictions: {pred_dir}")
    print("")
    print("panopticapi is available — the compose step (prediction")
    print("bitmaps → panoptic PNG + segments_info) is per-model")
    print("glue not yet in the scaffold.  Histogram summary of")
    print("predictions follows so operators can validate staging:")
    print("")
    return _histogram_fallback(pred_dir)


def main(argv: list[str]) -> int:
    try:
        pred_dir, ann_path, ann_format, panoptic_png_dir = _parse_argv(argv)
    except SystemExit as e:
        print(e, file=sys.stderr)
        return 2
    if not ann_path.exists():
        print(f"error: annotations file not found: {ann_path}", file=sys.stderr)
        return 2

    if ann_format == "panoptic":
        return _run_panopticapi(pred_dir, ann_path, panoptic_png_dir)

    # instances (default)
    try:
        from pycocotools import mask as _  # noqa: F401
    except ImportError:
        return _histogram_fallback(pred_dir)

    return _run_pycocotools(pred_dir, ann_path)


if __name__ == "__main__":
    sys.exit(main(sys.argv))
