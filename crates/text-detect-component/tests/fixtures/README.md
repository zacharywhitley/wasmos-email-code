# CRAFT / DBNet / PP-OCR text-detect numerics-validation fixtures

Each subdirectory holds one bundle's numerics fixture — produced by
`scripts/compute_reference.py` and consumed by
`tests/reference_numerics.rs`.  Structural sibling of
`crates/trocr-recognize-component/tests/fixtures/`.

## Layout

    fixtures/
      craft-mlt-25k/
        input_image.png              — verbatim bytes the fixture pipeline read
        preprocessor_config.json     — HF-style {"max_side_length", "mag_ratio",
                                        "image_mean", "image_std", "stride"}
        preprocess.json              — {"shape": [1, 3, H, W], "pixel_values": [...]}
        heatmaps.json                — {"width": W, "height": H,
                                        "region": [<f32>...], "affinity": [<f32>...]}
        postprocess.json             — {"text_threshold": ..., "low_text": ...,
                                        "link_threshold": ..., "min_area": ...,
                                        "boxes": [{"x", "y", "width", "height",
                                                    "score"}, ...]}
        tolerance.json               — optional {"preprocess": <f32>}
      ...

The Rust harness discovers a fixture when *either* stage-1 gate pair
(`input_image.png` + `preprocess.json`) *or* stage-2 gate pair
(`heatmaps.json` + `postprocess.json`) is present.  Each stage's
assertion runs only if its pair is on disk, so a fixture can carry
just preprocess reference, just postprocess reference, or both.

## Stage coverage

1. **Preprocess** — decode PNG bytes → ratio-preserving resize →
   VGG-ImageNet normalize → CHW.  Gate: `input_image.png` +
   `preprocess.json`.  Asserts every pixel value matches Python
   within tolerance (default 1e-4, overridable per fixture).

2. **Postprocess** — CRAFT `(region, affinity)` heatmap pair →
   union-find on the 4-connected pixel grid → per-component
   bounding boxes.  Gate: `heatmaps.json` + `postprocess.json`.
   **Independent** of stage 1 — the heatmaps ARE the encoder's
   output, which lives behind `tegmentum:ai/inference`.  Asserts
   bbox counts, positions, dimensions match exactly; scores match
   within a tight tolerance (1e-5).

3. **Full pipeline** — encoder + preprocess + postprocess
   end-to-end.  Runs against a real CRAFT ONNX bundle; that lives
   in `crates/text-detect-composed-host/tests/` once we scaffold
   that runner (not exercised here).

## Generating a fixture

    cd crates/text-detect-component
    pip install torch onnxruntime pillow numpy
    python scripts/compute_reference.py \
        --model /path/to/local/craft-bundle \
        --image /path/to/page.png \
        --out tests/fixtures/craft-mlt-25k

The `--model` flag accepts a local directory holding
`model.onnx` + `preprocessor_config.json` (matches the shape the
`cognition-hf` importer stages a CRAFT bundle into).  Python side
is byte-stable given a fixed `(model, image)` — onnxruntime is
deterministic — so a committed fixture stays valid across
machines.

## Missing fixtures

`tests/reference_numerics.rs` is a **soft-gate**: it skips
gracefully with a `println!` explaining what's needed when no
fixture dir is present.  A fresh clone runs `cargo test -p
text-detect-component` green.  The moment an operator commits a
`craft-mlt-25k/` (or any other bundle) directory, the harness
picks it up and locks numerical parity.

## Tolerance

Preprocess numerics assert with `atol = 1e-4` — Rust's bilinear
+ VGG normalize match Python's f32 arithmetic exactly modulo
IEEE rounding.  Any larger deviation surfaces a real bug.

If a fixture legitimately needs a looser tolerance — e.g. a CRAFT
variant preprocesses through Pillow's bicubic path, which has a
documented ~5% pixel divergence from Keys' bicubic (see
[[pillow_bicubic_divergence]] in the auto-memory) — commit
`tolerance.json`:

    {"preprocess": 0.02}

Postprocess bbox positions/dimensions are exact (integer pixel
coordinates); scores are locked at `atol = 1e-5` and NOT
overridable — max-pooling over a component is deterministic.
