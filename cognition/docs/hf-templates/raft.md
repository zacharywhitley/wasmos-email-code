# HF template — RAFT (optical flow)

Canonical bundle for the `flow` capability.

## Canonical repo

`onnx-community/raft-small` (BSD-3-Clause).  Princeton-VL's
canonical iterative-refinement flow network.  GMFlow / PWC-Net
route through the same guest via `plan.rs`'s
`SemanticCapability::Estimate` / flow sub-branch (repo names
containing `raft` / `gmflow` / `pwcnet` / `pwc-net` /
`optical-flow`).

| Repo | Notes |
|---|---|
| `onnx-community/raft-small` | Default; ~5.5 M params; fast. |
| `onnx-community/raft-large` | Higher accuracy, ~5× slower. |
| `princeton-vl/RAFT` (native PyTorch) | Requires ONNX export step first. |

## Expected bundle shape

```
<bundle-root>/
├── manifest.json                # cognition-hf plan
├── config.json                  # optional (RAFT native has no HF card)
└── onnx/model.onnx              # two-input single-graph export
```

RAFT models on HF often ship without a HF card; `cognition-hf`
falls back to `--capability estimate --flow` when the operator
supplies the flag.  When the config declares
`model_type: raft`, plan.rs auto-routes.

## Preproc constants

| Field | Value | Notes |
|---|---|---|
| Input tensors  | `image1` + `image2` | Two frames |
| Input shape    | `[1, 3, H, W]` (H, W multiples of 8) | Stride constraint |
| Default target | `[1, 3, 384, 512]` | Overridden by graph schema when the export pins fixed dims |
| Normalise      | `[0, 1]` only (no ImageNet mean/std) | RAFT trains this way |

The guest resizes both frames to the target dims, feeds them
through the same shared encoder, and runs the recurrent GRU
refinement inside the network.

## Output shape

| Slot | Shape | Postproc |
|---|---|---|
| `flow` | `[N, 2, H, W]` | (dx, dy) per pixel; guest rescales vectors from model resolution → source resolution |

Output interleaved on the way out to match `wit/estimate.wit`'s
convention (`data: list<u8>` = row-major (dx, dy) f32 LE).

## Copy-paste

```bash
# 1. Stage the bundle.
cognition-hf plan onnx-community/raft-small --workspace-root .

# 2. Compose.
scripts/compose-substrate.sh flow

# 3. Smoke — needs two frames of the same dimensions.
target/release/flow-component-wasmos-linked \
    --component target/wasm32-wasip1/release/flow.composed.wasm \
    --model-dir <bundle-root> \
    --frame-a path/to/frame_10.png \
    --frame-b path/to/frame_11.png \
    --iterations 12 \
    --output /tmp/flow.json
```

## Related

- Guest: `crates/flow-estimate-component/`
- Runner: `crates/flow-component-wasmos-linked/`
- Adapter: `cognition-capability-adapter-estimate-flow`
- Bench: `scripts/bench-flow.sh` → KITTI Flow 2015 EPE.
