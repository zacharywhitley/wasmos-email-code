# Cognition HuggingFace importer — walkthrough

Companion to
[`cognition-huggingface-importer.md`](cognition-huggingface-importer.md)
(design memo).  This doc is the user-facing walkthrough: how to take
an arbitrary HuggingFace model card and end up with a running Cognition
composed pipeline.  Bundle-format details land in
[`cognition-hf-bundle-format.md`](cognition-hf-bundle-format.md).

## Overview

The D-arc is a five-step pipeline:

    HF card  →  cognition-hf plan   →  ImportPlan (manifest.json)
             →  cognition-hf fetch  →  weights + configs on disk
             →  wac plug compose    →  composed component wasm
             →  capability runner   →  live model output

`cognition-hf` (`crates/cognition-huggingface/`) drives steps 1-3;
`scripts/compose-hf.sh` drives step 3's composition; a per-capability
runner (`cognition-vit-runner`, `whisper-composed-host`,
`embed-component-wasmos-linked`, `cognition-gliner-runner`, …) drives
step 4.

**Capability runtime status as of 2026-09-24** (each is a distinct
`SemanticCapability` variant defined at
[`crates/cognition-huggingface/src/lib.rs`](../../crates/cognition-huggingface/src/lib.rs)):

| Capability | Status                                       | Verified against       |
|------------|----------------------------------------------|------------------------|
| Classify   | LIVE, real inference                         | google/vit-base-patch16-224 |
| Transcribe | LIVE, real transcription                     | openai/whisper-tiny.en |
| Embed      | LIVE, real vector                            | nomic-ai/nomic-embed-text-v1.5 |
| Ner        | LIVE, real entity extraction                 | knowledgator/gliner-multitask-v1.0 |
| Detect     | LIVE, real detection                         | yolov8n (Tier-1 bundle) |
| Generate   | LIVE, real inference (llama.cpp Metal GPU)   | TinyStories-656K.Q8_0; text-generation-runner `host-via-llama-cpp` |
| Recognize  | Structural — VED guest (`trocr-recognize-component`) + runner (`trocr-composed-host`) both live-shape, encoder + greedy decode + detokenize wired end-to-end; real HF-bundle validation is the follow-on | (structural against `microsoft/trocr-base-printed` shape) |

## CLI surface

Three subcommands on `cognition-hf` (bin at
[`crates/cognition-huggingface/src/bin/cognition_hf.rs`](../../crates/cognition-huggingface/src/bin/cognition_hf.rs)):

- **`plan <card-dir> --repo <owner/name> [--exec] [--runtime <r>] [--extra-plug <name=path>]`** —
  parses a local card bundle, produces the `ImportPlan`, writes
  `manifest.json` next to the card.  `--exec` runs the compose
  command directly via `scripts/compose-hf.sh`; without it the
  shell-runnable one-liner prints to stdout.  `--runtime` picks the
  inference-provider crate (`ort` | `litert` | `tvm` | `executorch` |
  `openvino`; default `ort`).  `--extra-plug` appends manual
  `--plug K=V` entries the plan doesn't auto-emit (typically the
  per-model tokenizer wasm).

- **`fetch <card-dir> [--into <dir>] [--exec]`** — reads the
  `manifest.json` a prior `plan` wrote and enumerates the HF fetch
  commands, one per artifact.  Without `--exec` the shell one-liners
  print; with `--exec` the fetches run through
  [`xet_fetch::fetch_all_blocking`](../../crates/cognition-huggingface/src/xet_fetch.rs)
  (Xet-aware transport, `HF_TOKEN` auto-detected, streamed to
  `.wasm-tmp` sibling + atomic rename per file).

- **`pack <card-dir> --repo <owner/name> [--into <bundle-dir>] [--runtime <r>]`** —
  end-to-end: `plan` + `fetch --exec` + compose, all landing inside
  one `<bundle-dir>` (`dist/<repo-sanitized>.cognition` by default).
  Produces the on-disk shape documented at
  [`cognition-hf-bundle-format.md`](cognition-hf-bundle-format.md).

## Full example: whisper transcription end-to-end

The JFK inaugural quote.  Assumes a workstation with wasi-sdk on
`PATH`, ORT native lib on the linker path, and `~/.cargo/bin` on
`PATH`.  Every command below was run for real; the output is
reproduced verbatim.

### Step 1 — fetch the card metadata

    mkdir -p /tmp/whisper-tiny-en
    for f in config.json preprocessor_config.json tokenizer_config.json; do
      curl -sSL --fail -o "/tmp/whisper-tiny-en/$f" \
        "https://huggingface.co/openai/whisper-tiny.en/resolve/main/$f"
    done

### Step 2 — plan + compose

`cognition-hf plan --exec` runs `scripts/compose-hf.sh`, which
(via `scripts/lib/componentize.sh`) auto-builds and componentizes
the guest (`whisper-transcribe-component`) and every plug whose
satisfier crate is in-tree.

    ./target/debug/cognition-hf plan /tmp/whisper-tiny-en \
        --repo openai/whisper-tiny.en \
        --extra-plug tokenizer-source=$HOME/git/stringcheese/crates/stringcheese-tokenizer-component-hf-source/target/wasm32-wasip1/release/stringcheese_tokenizer_component_hf_source.wasm \
        --exec
    # → dist/openai-whisper-tiny.en.composed.wasm (5.5 MB)

Whisper migrated from the baked-pack
`tegmentum:tokenizer/tokenizer@0.1.0` (one component per model,
vocab compiled in) to the runtime-bytes
`tegmentum:tokenizer/tokenizer-source@0.1.0` on 2026-09-25 — the
same interface embed/e5/gliner/trocr use.  The composed artifact
no longer bakes a whisper vocab; the guest reads `tokenizer.json`
across the inference metadata seam (same route as
`preprocessor_config.json`), so a bundle can carry either the
English-only or the multilingual tokenizer and the artifact just
works.  See [[whisper_tokenizer_vocab_mismatch]] for the failure
mode that motivated the switch.

Build the runtime-bytes satisfier from the stringcheese sibling
(only needed once — same wasm serves every consumer):

    cd ~/git/stringcheese/crates/stringcheese-tokenizer-component-hf-source
    cargo component build --release --target wasm32-wasip1 --features wit-component
    # → target/wasm32-wasip1/release/stringcheese_tokenizer_component_hf_source.wasm (~2.4 MB)

The `wit-component` feature enables `parity-real-vocab`; without
it the component builds as a ~14 KB stub whose `decode()` returns
`Other("enable the parity-real-vocab feature")` at every call.
`scripts/compose-whisper-ort.sh` has a size gate that catches the
stub build before it can be plugged.

### Step 3 — layout the model directory

Whisper is a two-bundle capability: the guest calls
`inf::load("whisper-encoder")` and `inf::load("whisper-decoder")`
as separate `tegmentum:ai/inference` loads.  Each bundle is a
sibling directory under the runner's preopen root:

    /tmp/wh-models/
      whisper-encoder/
        model.onnx                    (Xenova/whisper-tiny.en onnx/encoder_model.onnx)
        config.json
        preprocessor_config.json
        generation_config.json
        tokenizer.json                (Xenova/whisper-tiny.en tokenizer.json)
      whisper-decoder/
        model.onnx                    (Xenova/whisper-tiny.en onnx/decoder_model.onnx — NOT the _merged variant)
        config.json
        preprocessor_config.json
        generation_config.json

`preprocessor_config.json`, `generation_config.json`, and
`tokenizer.json` are in the inference-provider's
`METADATA_FILENAMES` allowlist
([`crates/inference-provider-ort/src/lib.rs`](../../crates/inference-provider-ort/src/lib.rs)),
so the guest reads them via `model.metadata("<name>")`.  Whisper
reads mel-spectrogram parameters from `preprocessor_config.json`,
decoding defaults from `generation_config.json`, and the BPE
vocabulary from `tokenizer.json` (piped into
`TokenizerHandle::from_json` at transcribe() start).  The
encoder's `tokenizer.json` is what matters; the decoder bundle
carries a copy for symmetry but is not consulted.  Using a
multilingual bundle (openai/whisper-tiny) just works — swap in
its `tokenizer.json` + ONNX weights, same composed artifact.

### Step 4 — run

    ./scripts/native-build.sh run -p whisper-composed-host --release -- \
        --component dist/openai-whisper-tiny.en.composed.wasm \
        --model-dir /tmp/wh-models \
        --audio /tmp/jfk.wav
    mode:        composed (wasmos-linked)
    component:   dist/openai-whisper-tiny.en.composed.wasm
    model-dir:   /tmp/wh-models
    audio:       /tmp/jfk.wav (176000 samples @ 16000 Hz, 1 channel(s))
    inference:   1.383s (119 chars)
    And so my fellow Americans ask not what your country can do for you,
    ask what you can do for your country.<|endoftext|>

`./scripts/native-build.sh` is the workspace's native-build wrapper —
it strips `WASI_SDK_PATH` from the environment before invoking `cargo`
so the host build doesn't accidentally pick up the wasm-targeted
clang.  Direct `cargo run` on a wsvm-active shell fails with
`library 'clang_rt.osx' not found`.

## Recognize walkthrough (TrOCR / Donut / Nougat)

Structurally symmetric to whisper — the same wasip1+adapter compose
path, the same two-bundle runtime layout, the same wasmos-linked
runner shape.  Differences from whisper are I/O direction (image
in / text out) and the tokenizer variant (a stringcheese BPE that
matches the target model family).

    /tmp/trocr-models/
      trocr-encoder/
        model.onnx                    (Xenova/trocr-base-printed onnx/encoder_model.onnx)
        config.json
        preprocessor_config.json
        generation_config.json
      trocr-decoder/
        model.onnx                    (Xenova/trocr-base-printed onnx/decoder_model.onnx)
        config.json
        preprocessor_config.json
        generation_config.json

The `preprocessor_config.json` gives image size + mean/std (TrOCR-base
is 384×384, mean/std = [0.5, 0.5, 0.5]).  The `generation_config.json`
seeds the greedy loop (decoder_start_token_id, eos_token_id,
pad_token_id, max_length; TrOCR-base defaults are 2 / 2 / 1 / 20 —
also the guest's family fallback when the file is absent).

    ./scripts/native-build.sh run -p trocr-composed-host --release -- \
        --component dist/microsoft-trocr-base-printed.composed.wasm \
        --model-dir /tmp/trocr-models \
        --image /tmp/receipt.jpg

### Numerics validation

`trocr-recognize-component/tests/reference_numerics.rs` is a
fixture-driven harness that asserts the guest's preprocess pipeline
matches HF's Python `TrOCRProcessor` output byte-for-byte (within
`atol = 1e-4`).  Generate a fixture for any bundle:

    cd crates/trocr-recognize-component
    pip install torch transformers pillow numpy
    python scripts/compute_reference.py \
        --model microsoft/trocr-base-printed \
        --image /path/to/sample.png \
        --out tests/fixtures/trocr-base-printed

**Skip the second download when you already have the bundle.**
The `--model` flag accepts either an HF repo id (behavior above,
which triggers a Python-side HF Hub fetch — Xet-enabled iff
`huggingface_hub[xet]` is installed) OR a local directory holding
an already-downloaded HF snapshot.  If you already ran
`cognition-hf fetch --into <dir> --exec` (which uses the
workspace's Xet-aware `xet_fetch::fetch_all_blocking` transport),
point the script at that directory and skip the redundant download:

    python scripts/compute_reference.py \
        --model /tmp/hf-cache/microsoft-trocr-base-printed \
        --image /path/to/sample.png \
        --out tests/fixtures/trocr-base-printed

The script prints which mode it's using at startup so the
"am I re-downloading?" question stays answered up-front.  Same
`--model` shape applies to `whisper-transcribe-component`'s
sibling script.

The fixture directory holds the input image + JSON references for
each pipeline stage.  Assertion coverage:

  * **Stage 1** — preprocess (bilinear resize + normalize + CHW)
    against `preprocess.json`.  Always runs on a discovered fixture.
  * **Stage 2** — greedy decode replay: recorded per-step logits
    (`decoder_logits.json`) fed through
    `cognition-greedy-decoder`'s greedy_decode via a mock DecoderStep,
    asserting the token sequence matches `greedy_tokens.json`.
    Validates the argmax + EOS + max-length termination against
    real model output.  Runs when both JSONs are present.
  * **Stage 3** — end-to-end composed-wasm run: drives the actual
    `dist/trocr-ort.wasm` through `trocr-composed-host`'s
    `run_recognize_text` and asserts the returned text matches
    `greedy_tokens.json`'s `text` field.  Lives in
    `crates/trocr-composed-host/tests/recognize_reference.rs`;
    activated when `COGNITION_TROCR_COMPONENT`,
    `COGNITION_TROCR_MODEL_DIR`, and `COGNITION_TROCR_FIXTURES`
    env vars are set:

        COGNITION_TROCR_COMPONENT=dist/trocr-ort.wasm \
        COGNITION_TROCR_MODEL_DIR=/tmp/trocr-models \
        COGNITION_TROCR_FIXTURES=crates/trocr-recognize-component/tests/fixtures \
            ./scripts/native-build.sh test -p trocr-composed-host \
                --test recognize_reference

The harness is a **soft-gate** — with no fixtures committed and no
env vars set it skips clean, and each stage activates independently
as its inputs land.  A self-check fixture (`synthetic-4x4`) covers
stages 1 and 2 without needing a real HF bundle.

Fixtures are byte-stable given a fixed `(model, image)` — HF's
processors are deterministic — so a committed fixture stays valid
across machines.

## Common gotchas

- **Xenova's `decoder_model_merged.onnx` needs a `use_cache_branch`
  input the guest doesn't pass.**  The `_merged` variant fuses the
  first-pass (no KV cache) and subsequent-step (with KV cache) graphs
  behind a boolean input; whisper-transcribe-component's decoder
  loop doesn't emit it.  Fetch the non-merged
  `Xenova/whisper-tiny.en/onnx/decoder_model.onnx` variant instead.

- **HuggingFace's canonical whisper repos (`openai/whisper-*`) ship
  safetensors + PyTorch; ONNX exports live at `Xenova/whisper-*`.**
  This applies to most transformer families — HuggingFace's canonical
  form is PyTorch/safetensors; the Xenova organization mirrors the
  same architectures as ONNX exports for use with onnxruntime-web.
  When a capability's runtime is ORT, the caller fetches the card
  metadata from the canonical repo and the ONNX weights from Xenova.

- **Per-capability preopen paths.**  Each capability's runner (e.g.
  [`whisper-composed-host`](../../crates/whisper-composed-host/src/host/mod.rs),
  [`embed-component-wasmos-linked`](../../crates/embed-component-wasmos-linked/src/host/mod.rs))
  wires its own WASI preopen at a hardcoded mount point.  Whisper
  preopens `<model-dir>` at `/models`; embed hardcodes
  `/models/nomic-embed-text-v1.5`.  A future slice may unify these
  through a shared "compose-host preopen convention" helper.

- **wasip1 + wasi-preview1 adapter, not wasip2.**  Plug wasms MUST
  be built at `wasm32-wasip1` + componentized via
  `wasm-tools component new --adapt wasi_snapshot_preview1=<adapter>`
  (`scripts/lib/componentize.sh`).  Rust's built-in `wasm32-wasip2`
  target emits method-subset `wasi:io/streams@0.2.6` imports; two
  plugs with disjoint method subsets exercise wasmos-compose's
  union-synthesis machinery and hit the SubResource-outer-alias
  wall.  The wasip1 + adapter-46.0.1 path emits full-interface
  `wasi:io/streams@0.2.12` imports — no union to synthesize, no
  wall.  This is enforced automatically:
  [`ImportPlan::to_compose_command`](../../crates/cognition-huggingface/src/plan.rs)
  emits `target/wasm32-wasip1/release/<crate>.wasm` for every plug.

## How to add a new capability

1. **WIT world**: pick or add a semantic interface in
   `wit/<capability>.wit` (imports at the outer world's boundary
   are the host's problem; exports are what a caller sees).
2. **Guest crate**: implement the WIT world in a new
   `crates/<capability>-component/` (or reuse an existing one).
   Follow the piper/whisper/embed pattern:
   [`crate-type = ["cdylib", "rlib"]`, `wit_bindgen::generate!({...})`,
    build via `cargo build --target wasm32-wasip1 --release`].
3. **Enum variant**: add to `SemanticCapability` in
   [`crates/cognition-huggingface/src/lib.rs`](../../crates/cognition-huggingface/src/lib.rs).
   Extend `from_hf_pipeline_tag` and, where applicable, the
   architecture-suffix + model_type heuristics in
   [`crates/cognition-huggingface/src/card.rs`](../../crates/cognition-huggingface/src/card.rs).
4. **Routing table**: add a match arm in `route_capability` at
   [`crates/cognition-huggingface/src/plan.rs`](../../crates/cognition-huggingface/src/plan.rs)
   returning `(runtime_component_crate_name, wit_world, plugs)`.
   Every plug is a `PlugSpec { name, satisfier_crate, required_interface }`;
   `satisfier_crate: Some(...)` auto-plugs at compose time,
   `None` means the caller supplies via `--extra-plug`.
5. **Artifact list**: update `plan_artifacts` in `plan.rs` to declare
   which capability-specific files the runtime needs
   (tokenizer.json, preprocessor_config.json, generation_config.json).
6. **Preprocessor**: if the capability needs audio/vision
   preprocessing, add a `PreprocessorSpec` variant + a
   `plan_preprocessor` arm.
7. **Runner**: write (or reuse) a `<capability>-composed-host` crate
   that wires wasmtime + wasmos-runtime + host:onnx-runtime + the
   capability's WIT world.  Take
   [`cognition-vit-runner`](../../crates/cognition-vit-runner/src/lib.rs)
   as the minimal template.

## Execution-provider selection + browser deployment

Every cognition runner (ocr / whisper / gliner / embed / embed-e5)
takes `--execution-provider {cpu,coreml,web-gpu}` and routes it
through `ORT_EP` + `INFERENCE_PROVIDER_ORT_EP` env vars.
Per-EP knobs (bucket cache mode, preferred-layout,
graph-capture, ...) reach the ORT SessionBuilder via
`INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON` — same JSON schema as
[`docs/spec/host-onnx-runtime-execution-providers.md`](../../docs/spec/host-onnx-runtime-execution-providers.md)
§2.2 (works on both `wasmos-host-primitives-w48` and the
abstracted `wasmos-host-primitives` as of 2026-09-26).

The recommended production config for a Bert-family embedder
(nomic-embed-text-v1.5, e5-small-v2) is WebGPU + bucket cache:

    INFERENCE_PROVIDER_ORT_EP=web-gpu \
    INFERENCE_PROVIDER_ORT_EP_OPTIONS_JSON='{"web-gpu":{"storage-buffer-cache-mode":"bucket","uniform-buffer-cache-mode":"bucket","query-resolve-buffer-cache-mode":"bucket","default-buffer-cache-mode":"bucket"}}' \
    ./target/release/embed-component-wasmos-linked \
      --component dist/nomic-ai-nomic-embed-text-v1.5.composed.wasm \
      --model-dir /path/to/cognition-models \
      --text "..." \
      --execution-provider web-gpu

### WebGPU cold-start priming (browser deployment)

**Warm WebGPU beats every other EP** on cognition's embed/OCR
workloads.  But the FIRST WebGPU inference on a fresh process is
~85% WGSL shader compile — 526s cold on nomic-embed-text-v1.5 vs
44s warm.  On native macOS Apple's Metal function cache
(`/var/folders/.../C/com.apple.metal/`) persists compiled
shaders per-user across processes so the cost is paid once.  In
browsers, Dawn's `GPUPipelineCache` does the same **per-origin**
in browser storage.

**Deployment pattern for a web frontend**:

1. On first page load, run a synthetic warmup inference behind
   a loading UI (e.g. embed `"warmup"` and discard the vector).
   Primes the browser's per-origin Dawn cache.
2. Return the loading UI when the warmup completes.  From this
   point on this user's WebGPU inferences are warm-state fast.
3. Serve the app with **COOP + COEP** headers
   (`Cross-Origin-Opener-Policy: same-origin` +
   `Cross-Origin-Embedder-Policy: require-corp`) so the browser
   trusts the per-origin cache across sessions and doesn't
   partition it.
4. Cache invalidation is on model-content-hash: shipping a new
   composed .wasm produces a new shader set that recompiles
   once on next visit.  Consider staged rollouts to spread the
   cold-start cost across a user cohort rather than a single
   deploy event.

Same recipe from
[`docs/spec/host-onnx-runtime-execution-providers.md`](../../docs/spec/host-onnx-runtime-execution-providers.md)
§7.8, mirrored here so operators wiring a browser deployment
don't have to hunt through the spec doc.
