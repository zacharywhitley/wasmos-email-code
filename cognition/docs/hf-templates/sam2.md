# HF template — SAM-2 (Segment-Anything V2)

Canonical bundle for the `segment-sam2` capability sub-branch.

## Canonical repo

`facebook/sam2-hiera-large` (Apache-2.0).  Alternate variants
route to the same guest through `plan.rs`'s SAM-2 sub-branch
whenever the repo name matches `sam2` / `sam-2` / `sam_2` /
`segment-anything` / `/sam-`:

| Repo | Backbone | Notes |
|---|---|---|
| `facebook/sam2-hiera-large`  | Hiera-Large  | Highest quality, ~650 MB total. |
| `facebook/sam2-hiera-base-plus` | Hiera-B+  | ~370 MB, ~2× faster than Large. |
| `facebook/sam2-hiera-small`  | Hiera-Small | ~150 MB, fastest CPU path. |
| `facebook/sam2-hiera-tiny`   | Hiera-Tiny  | ~110 MB, mobile / browser target. |

## Expected bundle shape (post-`cognition-hf plan`)

```
<bundle-root>/
├── manifest.json                # cognition-hf-emitted plan
├── config.json                  # HF card
├── preprocessor_config.json     # HF image processor
├── encoder.onnx                 # image encoder graph
├── decoder.onnx                 # mask decoder graph
└── labels.json                  # empty [] for prompt-driven SAM-2
```

The guest (`crates/segment-sam2-component/`) resolves the two
graphs by name — `encoder` + `decoder`, matching Meta's export
convention.  Xenova / onnx-community reconversions sometimes
ship a single `model.onnx`; those require re-export against the
two-graph shape.

## Preproc constants

| Field | Value | Source |
|---|---|---|
| Input tensor  | `pixel_values` | Meta's export |
| Encoder input | `[1, 3, 1024, 1024]` | Hiera default |
| Normalise     | ImageNet (mean `[0.485, 0.456, 0.406]`, std `[0.229, 0.224, 0.225]`) | preprocessor_config.json |
| Resize target | 1024 (square) | encoder-declared |

## Decoder inputs (SAM-2 convention)

| Slot | Shape | Notes |
|---|---|---|
| `image_embed`      | `[1, 256, 64, 64]`     | from encoder output |
| `point_coords`     | `[1, N, 2]`            | pixel-space, encoder frame |
| `point_labels`     | `[1, N]`               | 1=pos, 0=neg, 2=box-TL, 3=box-BR |
| `mask_input`       | `[1, 1, 256, 256]`     | prior mask; zeros = no prior |
| `has_mask_input`   | `[1]`                  | 0.0 or 1.0 |
| `orig_im_size`     | `[2]` (i64)            | (h, w) source dims |

## Decoder outputs

| Slot | Shape | Postproc |
|---|---|---|
| `masks`           | `[1, K, H_src, W_src]` | logits; threshold at 0 → bitmap |
| `iou_predictions` | `[1, K]`               | pick top; use as `score` |

K = 3 in Meta's multimask default; the guest picks the highest-IoU
mask.  When the decoder emits at low-res (256×256 for some
Xenova exports), the guest nearest-resizes back to source dims.

## Copy-paste

```bash
# 1. Stage the bundle (Xet-backed).
cognition-hf plan facebook/sam2-hiera-large --workspace-root .

# 2. Compose the substrate.
scripts/compose-substrate.sh segment-sam2

# 3. Smoke a prompt via the runner CLI.
target/release/segment-component-wasmos-linked \
    --component target/wasm32-wasip1/release/segment.sam2.composed.wasm \
    --model-dir <bundle-root> \
    --image path/to/frame.jpg \
    --prompt box:100,100,200,200 \
    --mask-format bitmap \
    --output /tmp/mask.json
```

## Related

- Guest: `crates/segment-sam2-component/`
- Runner: `crates/segment-component-wasmos-linked/`
- Adapter: `cognition-capability-adapter-segment-composed`
  (routes SAM-family bundles through the same trait surface)
- Plan routing: `plan.rs`'s `SemanticCapability::Segment` arm's
  SAM-2 sub-branch.
