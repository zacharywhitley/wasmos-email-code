#!/usr/bin/env python3
"""
Produce numerics-validation fixtures for `text-detect-component`.

Reads a CRAFT / DBNet / PP-OCR-shaped bundle + a test image, drives a
minimal reference preprocess + encoder + postprocess pipeline, and
emits JSON files the Rust test suite (`tests/reference_numerics.rs`)
loads back to assert byte-exact numerics against the guest.

Fixtures produced under `<out-dir>/`:

  input_image.png              (verbatim source bytes)
  preprocessor_config.json     (copied from the bundle if a local
                                dir is passed; harness reads this to
                                override CRAFT_DEFAULT)
  preprocess.json              {"shape": [1, 3, H, W], "pixel_values": [...]}
  heatmaps.json                {"width": W, "height": H,
                                "region": [<f32>...], "affinity": [<f32>...]}
                               (produced from encoder output; heatmap
                                dim is target/2 for CRAFT's stride-2 head)
  postprocess.json             {"text_threshold": ..., "low_text": ...,
                                "link_threshold": ..., "min_area": ...,
                                "boxes": [{"x", "y", "width", "height",
                                            "score"}, ...]}

The Rust test loads these back, runs each stage of the guest against
the same inputs, and asserts pixel_values + boxes match the reference.

Reference algorithms:

  * Preprocess — PIL bilinear resize (matches `Image.BILINEAR`
    pixel-center convention exactly, same convention as the `image`
    crate's default `Triangle` filter) + numpy VGG normalize + CHW.
    Matches JaidedAI EasyOCR's `resize_aspect_ratio` +
    `normalizeMeanVariance` in `easyocr/craft_utils.py`, which is
    the shape the Rust preprocess module docstring pins to.

  * Encoder — onnxruntime session over the bundle's `model.onnx`.
    Deterministic given the same input.

  * Postprocess — scipy.ndimage.label with connectivity=1 (4-connected
    pixel graph, same topology text-detect's union-find uses).  Per-
    component: `numpy.argwhere` extents + `numpy.max` over the region
    heatmap slice.  Byte-exact reference for the Rust union-find output
    modulo box ordering (Rust walks pixel-by-pixel row-major; Python
    labels sort by first-visit, which usually differ — the Rust harness
    sorts both sides before comparing).

USAGE
-----

  pip install onnxruntime pillow numpy scipy
  python compute_reference.py \\
      --model /path/to/local/craft-bundle \\
      --image /path/to/page.png \\
      --out ../tests/fixtures/craft-mlt-25k

`--model` accepts a local directory holding `model.onnx` +
`preprocessor_config.json`.  Matches the shape the workspace's
`cognition-hf fetch` importer stages a CRAFT bundle into.  Repo-id
downloads are NOT supported by this script — CRAFT bundles aren't
transformers-family models and don't have a canonical HF Hub layout.
Point at a local snapshot instead.
"""

import argparse
import json
import sys
from pathlib import Path


# CRAFT_DEFAULT from `crates/text-detect-component/src/config.rs`.
# Kept in-sync with the Rust side; a fixture-time drift here shows up
# as a preprocess numerics divergence in the Rust harness.
DEFAULT_MAX_SIDE = 2560
DEFAULT_MAG_RATIO = 1.5
DEFAULT_STRIDE = 32
VGG_MEAN = [0.485, 0.456, 0.406]
VGG_STD = [0.229, 0.224, 0.225]

# PostprocessConfig::CRAFT_DEFAULT.
DEFAULT_TEXT_THRESHOLD = 0.7
DEFAULT_LOW_TEXT = 0.4
DEFAULT_LINK_THRESHOLD = 0.4
DEFAULT_MIN_AREA = 10


def compute_resized_dims(sw, sh, max_side, mag_ratio):
    """Match `preprocess::compute_resized_dims` verbatim."""
    target_size = mag_ratio * max(sw, sh)
    if target_size > max_side:
        ratio = max_side / max(sw, sh)
    else:
        ratio = mag_ratio
    new_w = max(1, round(sw * ratio))
    new_h = max(1, round(sh * ratio))
    return new_w, new_h, ratio


def pad_to_stride(w, h, stride):
    """Match `preprocess::pad_to_stride`."""
    s = max(1, stride)
    up_w = ((w + s - 1) // s) * s
    up_h = ((h + s - 1) // s) * s
    return max(s, up_w), max(s, up_h)


def load_preprocessor_config(model_dir):
    """
    Read the bundle's `preprocessor_config.json` if it exists.  Return
    a dict with (max_side_length, mag_ratio, image_mean, image_std,
    stride), falling back to CRAFT_DEFAULT for any missing field.
    """
    cfg_path = Path(model_dir) / "preprocessor_config.json"
    raw = {}
    if cfg_path.exists():
        try:
            raw = json.loads(cfg_path.read_text())
        except Exception as e:
            print(f"warn: failed to parse {cfg_path}: {e}", file=sys.stderr)
    mean = raw.get("image_mean") or VGG_MEAN
    std = raw.get("image_std") or VGG_STD
    if len(mean) != 3:
        mean = VGG_MEAN
    if len(std) != 3:
        std = VGG_STD
    return {
        "max_side_length": int(raw.get("max_side_length", DEFAULT_MAX_SIDE)),
        "mag_ratio": float(raw.get("mag_ratio", DEFAULT_MAG_RATIO)),
        "image_mean": [float(x) for x in mean],
        "image_std": [float(x) for x in std],
        "stride": int(raw.get("stride", DEFAULT_STRIDE)),
    }


def run_preprocess(image, cfg, numpy):
    """
    Ratio-preserving resize + pad + normalize + CHW.  Matches
    `preprocess::run` step-for-step.  Returns
    (pixel_values_f32_flat, target_h, target_w, ratio).
    """
    from PIL import Image
    sw, sh = image.size
    new_w, new_h, ratio = compute_resized_dims(
        sw, sh, cfg["max_side_length"], cfg["mag_ratio"]
    )
    target_w, target_h = pad_to_stride(new_w, new_h, cfg["stride"])
    resized = image.resize((new_w, new_h), Image.BILINEAR)
    arr = numpy.asarray(resized, dtype=numpy.uint8)  # H, W, 3
    # Pad with mean * 255 so post-normalize the pad region is exactly 0.
    mean_u8 = numpy.array(
        [round(m * 255) for m in cfg["image_mean"]], dtype=numpy.uint8
    )
    canvas = numpy.tile(mean_u8, (target_h, target_w, 1))
    canvas[:new_h, :new_w, :] = arr
    # Normalize + HWC → CHW.
    canvas_f32 = canvas.astype(numpy.float32) / 255.0
    mean = numpy.array(cfg["image_mean"], dtype=numpy.float32)
    std = numpy.array(cfg["image_std"], dtype=numpy.float32)
    canvas_f32 = (canvas_f32 - mean) / std
    chw = canvas_f32.transpose(2, 0, 1)  # 3, H, W
    return chw.reshape(-1), target_h, target_w, ratio


def run_encoder(model_dir, pixel_values_1x3xhxw, ort):
    """
    Run the CRAFT ONNX bundle.  Returns (region_2d, affinity_2d) as
    two H/2 x W/2 numpy arrays.

    Mirrors `text_detect_component::split_craft_heatmaps` exactly —
    that impl reads `outputs[0]` (the score_map with shape
    `[1, H/2, W/2, 2]`) regardless of whether the ONNX export
    additionally emits a feature_map or other auxiliary tensors.
    Deinterleave along the trailing 2-channel dim: channel 0 =
    region_score, channel 1 = affinity_score.
    """
    session = ort.InferenceSession(str(Path(model_dir) / "model.onnx"))
    input_name = session.get_inputs()[0].name
    outputs = session.run(None, {input_name: pixel_values_1x3xhxw})
    # The guest reads outputs[0] only.  Support two shapes:
    #   * [1, H/2, W/2, 2] — NHWC, the canonical CRAFT export
    #     `inference4j/craft-mlt-25k` produces.
    #   * [H/2, W/2, 2]    — batch stripped.
    y = outputs[0]
    if y.ndim == 4 and y.shape[0] == 1:
        y = y[0]
    if y.ndim != 3 or y.shape[-1] != 2:
        raise ValueError(
            f"unexpected score_map shape {outputs[0].shape} — "
            "expected [1, H/2, W/2, 2] or [H/2, W/2, 2]"
        )
    region = y[:, :, 0]
    affinity = y[:, :, 1]
    return region.astype("float32"), affinity.astype("float32")


def run_postprocess(region, affinity, cfg, numpy, scipy_ndimage):
    """
    Reference postprocess: union-find over 4-connected pixels where
    `region >= low_text OR affinity >= link_threshold`, then per-
    component (bbox, max region score), then drop components whose
    area < min_area or max region score < text_threshold.

    Mirrors `postprocess::postprocess` step-for-step, but uses
    scipy's labeled-image machinery as the independent implementation.
    """
    combined = (region >= cfg["low_text"]) | (affinity >= cfg["link_threshold"])
    labels, num = scipy_ndimage.label(
        combined,
        structure=numpy.array(
            [
                [0, 1, 0],
                [1, 1, 1],
                [0, 1, 0],
            ]
        ),  # 4-connected
    )
    boxes = []
    for lbl in range(1, num + 1):
        mask = labels == lbl
        area = int(mask.sum())
        if area < cfg["min_area"]:
            continue
        max_region = float(region[mask].max())
        if max_region < cfg["text_threshold"]:
            continue
        ys, xs = numpy.where(mask)
        boxes.append(
            {
                "x": int(xs.min()),
                "y": int(ys.min()),
                "width": int(xs.max() - xs.min() + 1),
                "height": int(ys.max() - ys.min() + 1),
                "score": max_region,
            }
        )
    return boxes


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--model",
        required=True,
        type=Path,
        help="Local directory holding model.onnx + preprocessor_config.json "
        "(matches the shape `cognition-hf fetch --into <dir> --exec` "
        "stages a CRAFT bundle into).  Repo-id downloads not supported.",
    )
    parser.add_argument(
        "--image",
        required=True,
        type=Path,
        help="Path to a PNG / JPEG the fixture pipeline reads.  Copied "
        "verbatim into <out-dir>/input_image.png so the Rust side reads "
        "the exact same bytes.",
    )
    parser.add_argument(
        "--out",
        required=True,
        type=Path,
        help="Directory the fixture files land in.  Created if absent.",
    )
    parser.add_argument(
        "--text-threshold",
        type=float,
        default=DEFAULT_TEXT_THRESHOLD,
        help="Postprocess text_threshold (default 0.7 — CRAFT reference).",
    )
    parser.add_argument(
        "--low-text",
        type=float,
        default=DEFAULT_LOW_TEXT,
        help="Postprocess low_text (default 0.4).",
    )
    parser.add_argument(
        "--link-threshold",
        type=float,
        default=DEFAULT_LINK_THRESHOLD,
        help="Postprocess link_threshold (default 0.4).",
    )
    parser.add_argument(
        "--min-area",
        type=int,
        default=DEFAULT_MIN_AREA,
        help="Postprocess min_area (default 10).",
    )
    args = parser.parse_args()

    if not args.model.is_dir():
        print(
            f"--model must be a local directory (got {args.model}); repo-id "
            "downloads aren't supported for CRAFT bundles.  See the module "
            "docstring for the expected layout.",
            file=sys.stderr,
        )
        return 2

    try:
        import numpy
        import onnxruntime as ort
        from PIL import Image
        from scipy import ndimage
    except ImportError as e:
        print(
            f"missing dependency: {e}.  Install via "
            "`pip install onnxruntime pillow numpy scipy` and rerun.",
            file=sys.stderr,
        )
        return 2

    args.out.mkdir(parents=True, exist_ok=True)

    # 1. Copy source bytes verbatim.
    (args.out / "input_image.png").write_bytes(args.image.read_bytes())

    # 1b. Copy the bundle's preprocessor_config.json alongside the
    #     fixture so the Rust harness reads the same knobs Python did.
    src_preproc = args.model / "preprocessor_config.json"
    if src_preproc.exists():
        (args.out / "preprocessor_config.json").write_bytes(src_preproc.read_bytes())

    cfg = load_preprocessor_config(args.model)
    print(
        f"preprocess:  max_side={cfg['max_side_length']} "
        f"mag_ratio={cfg['mag_ratio']} stride={cfg['stride']}"
    )

    image = Image.open(args.image).convert("RGB")
    print(f"image:       {image.size[0]}x{image.size[1]} (source)")

    # 2. Preprocess.
    pixel_values_flat, target_h, target_w, ratio = run_preprocess(image, cfg, numpy)
    shape = [1, 3, int(target_h), int(target_w)]
    (args.out / "preprocess.json").write_text(
        json.dumps({"shape": shape, "pixel_values": pixel_values_flat.tolist()})
    )
    print(
        f"preprocess:  shape={shape}  ratio={ratio:.4f}  "
        f"len={len(pixel_values_flat)}"
    )

    # 3. Encoder pass.
    pixel_values_4d = pixel_values_flat.reshape(shape).astype("float32")
    region, affinity = run_encoder(args.model, pixel_values_4d, ort)
    hh, ww = region.shape
    (args.out / "heatmaps.json").write_text(
        json.dumps(
            {
                "width": int(ww),
                "height": int(hh),
                "region": region.reshape(-1).tolist(),
                "affinity": affinity.reshape(-1).tolist(),
            }
        )
    )
    print(
        f"encoder:     heatmap={ww}x{hh}  region[min,max]=[{region.min():.4f},{region.max():.4f}]  "
        f"affinity[min,max]=[{affinity.min():.4f},{affinity.max():.4f}]"
    )

    # 4. Postprocess.
    pp_cfg = {
        "text_threshold": args.text_threshold,
        "low_text": args.low_text,
        "link_threshold": args.link_threshold,
        "min_area": args.min_area,
    }
    boxes = run_postprocess(region, affinity, pp_cfg, numpy, ndimage)
    (args.out / "postprocess.json").write_text(
        json.dumps({**pp_cfg, "boxes": boxes})
    )
    print(f"postprocess: {len(boxes)} boxes")

    # 5. Source-space detections — bboxes walked back to the
    #    original image's pixel space.  Mirrors the guest's
    #    `postprocess::scale_to_source` call: multiply by
    #    `2 / preprocess_ratio` (CRAFT's output is half-resolution;
    #    preprocess resized by `ratio`) and clamp to source
    #    dimensions.  Written to `detections.json` — the shape the
    #    composed-host stage-3 harness at
    #    `crates/text-detect-composed-host/tests/detect_reference.rs`
    #    asserts against.
    sw, sh = image.size
    inv = 2.0 / ratio
    detections = []
    for b in boxes:
        x = b["x"] * inv
        y = b["y"] * inv
        w = b["width"] * inv
        h = b["height"] * inv
        x = min(max(x, 0.0), float(sw))
        y = min(max(y, 0.0), float(sh))
        w = max(min(w, float(sw) - x), 0.0)
        h = max(min(h, float(sh) - y), 0.0)
        detections.append(
            {
                "label": "",
                "confidence": b["score"],
                "x": x,
                "y": y,
                "width": w,
                "height": h,
            }
        )
    (args.out / "detections.json").write_text(
        json.dumps(
            {
                "source_width": int(sw),
                "source_height": int(sh),
                "preprocess_ratio": float(ratio),
                "detections": detections,
            }
        )
    )
    print(f"detections:  {len(detections)} source-space bboxes")

    print(
        f"\nFixture written to {args.out}.  Run the Rust harnesses next:\n"
        f"  ./scripts/native-build.sh test -p text-detect-component --test reference_numerics\n"
        f"  # For stage-3 (composed-wasm end-to-end):\n"
        f"  COGNITION_TEXT_DETECT_COMPONENT=dist/text-detect-ort.wasm \\\n"
        f"    COGNITION_TEXT_DETECT_MODEL_DIR=/path/to/models \\\n"
        f"    COGNITION_TEXT_DETECT_FIXTURES={args.out.parent} \\\n"
        f"    cargo test -p text-detect-composed-host --test detect_reference"
    )
    return 0


if __name__ == "__main__":
    sys.exit(main())
