# HF template — Depth-Anything V2

Canonical bundle for the `depth` capability.

## Canonical repo

`depth-anything/Depth-Anything-V2-Small` (Apache-2.0).  DPT +
MiDaS families share the same trait shape and route through the
same guest via `plan.rs`'s `SemanticCapability::Estimate` /
depth sub-branch.

| Repo | Params | Notes |
|---|---|---|
| `depth-anything/Depth-Anything-V2-Small` | ~25 M | Default; NYUv2 RMSE ~0.06 m. |
| `depth-anything/Depth-Anything-V2-Base`  | ~97 M | Better on outdoor / far-field. |
| `depth-anything/Depth-Anything-V2-Large` | ~335 M | Reference-quality; large. |
| `Intel/dpt-large` | ~343 M | DPT canonical; wider domain coverage. |
| `Intel/dpt-hybrid-midas` | ~123 M | ViT+ResNet hybrid; slower but robust. |

Xenova / onnx-community mirrors: `onnx-community/Depth-Anything-V2-Small`
is the reconverted export most browser / wasm callers use.

## Expected bundle shape

```
<bundle-root>/
├── manifest.json                # cognition-hf plan
├── config.json                  # HF card (model_type: depth_anything|dpt|midas)
├── preprocessor_config.json     # image processor
└── onnx/model.onnx              # single-graph export
```

## Preproc constants

| Field | Value | Source |
|---|---|---|
| Input tensor  | `pixel_values` | HF export convention |
| Input shape   | `[1, 3, 518, 518]` (V2) / `[1, 3, 384, 384]` (DPT) | encoder-declared |
| Normalise     | ImageNet (mean `[0.485, 0.456, 0.406]`, std `[0.229, 0.224, 0.225]`) | preprocessor_config.json |
| Patch multiple | 14 (Depth-Anything V2's DINOv2 patch size); resize target rounds down to multiple | guest constant |

## Output shape

| Slot | Shape | Postproc |
|---|---|---|
| `depth` | `[N, H, W]` or `[N, 1, H, W]` | (guest tolerates both) |

The guest applies caller-requested `depth-scale`:
- `normalized` — per-image min/max mapped to `[0, 1]` (default; Depth-Anything V2 is scale-free, not metric).
- `meters` — assumes model emits meters (for DPT / MiDaS-metric variants).
- `raw` — pass-through.

## Copy-paste

```bash
# 1. Stage the bundle.
cognition-hf plan depth-anything/Depth-Anything-V2-Small --workspace-root .

# 2. Compose.
scripts/compose-substrate.sh depth

# 3. Smoke via the runner CLI.
target/release/depth-component-wasmos-linked \
    --component target/wasm32-wasip1/release/depth.composed.wasm \
    --model-dir <bundle-root> \
    --image path/to/rgb.jpg \
    --scale normalized \
    --output /tmp/depth.json
```

## Related

- Guest: `crates/depth-estimate-component/`
- Runner: `crates/depth-component-wasmos-linked/`
- Adapter: `cognition-capability-adapter-estimate-depth`
- Bench: `scripts/bench-depth.sh` → NYUv2 RMSE.
