# Cognition HuggingFace importer — design memo

Queue item #4 + #6 of `docs/spec/cognition-semantic-model-
framework.md` §0.  Draft — Phase 0 (skeleton) filed as
part of the A-E execution.  Real implementation lands as
follow-up sessions.

## Goal

Given a HuggingFace model reference (repo, revision, task
tag), the importer:

1. Reads the HF model card + config bundle.
2. Maps the model's task to one of the framework's
   [`SemanticCapability`] slots.
3. Materializes the model artifact (safetensors / GGUF /
   ONNX) via `xet-model-fetch` (workspace shared).
4. Emits a Cognition manifest describing the model +
   tokenizer + preprocessor bundle.
5. Composes a component pipeline that satisfies the
   named capability's WIT interface using the artifact
   the manifest resolves.

## Vertical slice: Whisper

Whisper is the first implementation target because:

- Well-defined HF metadata (config.json, generation_config.json,
  preprocessor_config.json).
- The workspace already has `transcribe` capability
  shape via `cognition-transcribe-*`.
- Audio-in / text-out is a canonical semantic capability
  shape — validates the whole importer surface without
  edge cases.
- HuggingFace hosts multiple Whisper variants of varying
  size (tiny → large-v3) covering a real bench range.

The first Whisper slice imports `openai/whisper-tiny.en`:

- Model: ~39 MB safetensors.
- Preprocessor: Mel-spectrogram frontend.
- Tokenizer: BPE-style with 50257 vocab.
- Generation: Greedy + beam search.

## Design outline

### Manifest schema

Reuses the existing Cognition manifest surface (see
memory `xet_wasm_integration_state`).  New importer-
specific fields:

    hf:
      repo: openai/whisper-tiny.en
      revision: main
      pipeline_tag: automatic-speech-recognition
    inputs:
      audio:
        sample_rate: 16000
        channels: 1
    outputs:
      text:
        language: en

The `hf:` block is provenance — records where the artifact
came from so a re-import is reproducible.

### Component composition

For Whisper the composition target is the existing
`tegmentum:cognition/transcribe` WIT world.  The importer:

1. Selects a runtime component (ORT / TVM / ExecuTorch)
   that supports the model's architecture.
2. Wraps the runtime with a preprocessor component that
   turns raw PCM into Mel spectrograms.
3. Wraps that with a tokenizer/detokenizer component.
4. Composes via `wasmos-compose` into a single wasm
   satisfying the WIT world.

### Interop with existing capabilities

The importer emits Cognition-shaped manifests + pipelines
that:

- Route through the semantic-model-framework's
  `pipeline("transcribe", "whisper-tiny.en")` facade
  (queue item #10, landed in commit `a02ec5b`).
- Reuse the workspace's shared `xet-model-fetch` for
  weight delivery — no separate cache namespace.
- Emit WIT-shape metadata reachable via `catalog()` so
  a UI shows the imported model alongside built-ins.

## Phased plan

- **Phase 0 (this commit)** — crate skeleton +
  `SemanticCapability` enum + `from_hf_pipeline_tag` map
  + this design memo.
- **Phase 1** — `HuggingfaceCard` parser reading
  `config.json` + `preprocessor_config.json` + tokenizer
  config from an HF tree fetch.
- **Phase 2** — `ImportPlan` generator that turns the
  parsed card + user-selected runtime into a Cognition
  manifest.
- **Phase 3** — `wasmos-compose` driver that consumes
  the manifest and produces the composed wasm.
- **Phase 4** — Whisper vertical slice: end-to-end
  import + compose + run.  Test gate: transcribe a
  reference audio clip and match the HF reference output
  within a WER threshold.
- **Phase 5** — Additional importers per queue item #4:
  embed models (nomic, e5), classify (MobileNet, EfficientNet,
  ViT).

## Related work

- `xet-model-fetch` (memory `web_adopt_xet_cache_live`) —
  weight delivery.
- `cognition-transcribe-*` (piper-composed lane) —
  reference `transcribe` capability implementation.
- `stringcheese` (memory `stringcheese_tokenizers`) —
  Rust tokenizers for the tokenizer/detokenizer wrapper.
- `pipeline()` facade (`web/src/cognition/pipeline.js`) —
  the JS-side surface an imported model plugs into via
  `registerModel(...)`.

## Status

Skeleton crate landed at
`crates/cognition-huggingface/`.  No runtime code yet.
Phase 1-5 land in follow-up sessions.
