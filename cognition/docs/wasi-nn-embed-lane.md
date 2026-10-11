# wasi:nn embed lane

Text-embedding sibling of the image-classify wasi:nn native lanes.
The `wasi-nn-embed-smoke` consumer runs pre-tokenized int64 fixtures
through a satisfier of `host:onnx-runtime` (currently only the ORT
lane wired) into a sentence-transformer model, and reports
`first_token_sum` as a stable byte-identical oracle.

## One-line story

Same trilateral+ shape as image-classify: one wasmtime host binary
(`wasi-nn-native-host`, from `crates/wasi-nn-native-host`) serving
wasi:nn primitives — but instead of an image-decode+resize pipeline
feeding f32 tensors, the embed lane reads pre-tokenized int64
tensors (`input_ids` + `attention_mask` + `token_type_ids`) and
runs BERT-family inference.

## Live lane

`embed-ort-native` — e5-small-v2 (sentence-transformers, 384-dim
output) exported to ONNX, run through the ORT `host:onnx-runtime`
satisfier.

Measured 2026-08-29 (10-token prompt, "query: what is the capital
of France"):

```
inference_median_ms ≈ 5.2 ms
inference_min_ms    ≈ 4.0 ms
cold_inference_ms   ≈ 7.9 ms
first_token_sum     = -4.2292
```

Longer prompts scale quadratically with attention:

```
seq_len=10   → warm_min= 4.0 ms
seq_len=153  → warm_min=71.4 ms
```

## Cross-lane 128-token A/B (2026-08-29)

```
embed-ort-native              warm_min= 780.6 ms  first_token_sum=-4.2292
embed-litert-native (CPU)     warm_min=10071.4 ms first_token_sum=-4.2292
embed-litert-native-xnnpack   warm_min= 202.5 ms  first_token_sum=-4.2292
```

**Findings:** XNNPACK delegate is ~3.8x faster than ORT on this
model; LiteRT baseline CPU kernels are ~13x slower than ORT (both
run macOS Metal-Rosetta on x86_64 wheels; native ORT may be using
threading the baseline TFL kernels don't). Byte-identical
`first_token_sum` across all three lanes confirms cross-lane
parity. See `scripts/bench-embed-seq-len-sweep.sh` for the
reproducible harness.

## Cross-lane fixed-shape state

Both `model.onnx` and `model.tflite` are currently exported at
fixed [1, 128] input shape. A true seq-len sweep needs either:
- ONNX re-export with dynamic axes (via optimum-cli or hand-written
  torch.export recipe), then re-run of `scripts/export-e5-small-v2-tflite.sh`.
- Multiple artifact variants at different fixed shapes.

Runtime-side, the LiteRT satisfier now calls `ResizeInputTensor`
(commit `68d7bb8`) so a .tflite exported with dynamic ops will
accept any seq_len at call time. The current model.tflite baked
seq_len into a RESHAPE op during onnx2tf lowering, so the runtime
capability isn't yet exercised end-to-end.

## Reserved slots (not yet wired)

`embed-litert-native` and `embed-executorch-native` are wired as
SKIP rows in `scripts/bench-embed-all-runtimes.sh`. They light up
automatically once the corresponding cross-lane exports land:

- `e5-small-v2 → .tflite` for the LiteRT lane
- `e5-small-v2 → .pte` for the ExecuTorch lane

Cross-lane parity check for the embed lane is per-token `first_
token_sum` (should match to ~5e-4 across lanes; wider tolerance
than the image-classify argmax_value gold because BERT-family
outputs are more sensitive to EP-specific rounding).

## Prereqs

1. Model: e5-small-v2 checkpoint at
   `$E5_SMALL_V2_ROOT` (default `~/git/cognition-models/e5-small-v2`).
   Must contain `model.onnx` and `tokenizer.json`.
2. Python tokenizer wheel: `pip install tokenizers`.
3. Shared host runtime libs (same as image-classify —
   `EXECUTORCH_RS_EXECUTORCH_LIB_DIR` + `LITERT_LIB_DIR` for
   transitive dylib linkage on the shared `wasi-nn-native-host`
   binary; see `docs/wasi-nn-native-lanes.md` for the auto-discovery
   env var table).

## Fixture generation

```
python3 scripts/tokenize-e5-small.py \
    "query: what is the capital of France" \
    "$E5_SMALL_V2_ROOT" \
    "$EMBED_FIXTURE_DIR"    # default /tmp/e5-fixture
```

Emits three raw little-endian int64 arrays:

- `input_ids.bin`
- `attention_mask.bin`
- `token_type_ids.bin`  (all zeros for single-sentence input)

The smoke consumer reads `len(input_ids.bin) / 8` as the sequence
length.

## Running

```
# Single lane
scripts/bench-native-wasi-nn-embed-ort.sh

# All lanes (aggregator, live + SKIP)
scripts/bench-embed-all-runtimes.sh
scripts/bench-embed-all-runtimes.sh --json
scripts/bench-embed-all-runtimes.sh --legs=embed-ort-native
```

## Codec fast-path (tag 27)

The int64 tensor crossings motivated the `TAG_LIST_S64_VIEW`
codec fast-path (wasm-cm commit `0fdbf8f`, cognition-side commit
`34d50d8`). For small prompts (~10 tokens) the savings are
sub-millisecond; the fast-path is landed for LLM-scale prompts
(4K+ tokens where per-element TAG_S64 boxing becomes measurable).

## Cross-references

- Aggregator: `scripts/bench-embed-all-runtimes.sh`
- Compose recipe: `scripts/compose-wasi-nn-embed-ort-native.sh`
- Bench driver: `scripts/bench-native-wasi-nn-embed-ort.sh`
- Tokenizer: `scripts/tokenize-e5-small.py`
- Smoke crate: `crates/wasi-nn-embed-smoke/`
- Related codec fast-path: wasm-cm `crates/wasmcm-runtime-guest/src/codec.rs`
  + `web/src/runtime/codec.js` (TAG_LIST_S64_VIEW arm)
- Native-host cookbook (adding a fifth wasi:nn primitive follows
  the same four-piece pattern as ORT/LiteRT/ExecuTorch/TVM):
  `docs/wasi-nn-native-host-cookbook.md`
