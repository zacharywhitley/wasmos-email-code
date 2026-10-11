# `cognition-hf pack` bundle format

Companion to
[`cognition-hf-walkthrough.md`](cognition-hf-walkthrough.md) — this
doc specifies the on-disk shape `cognition-hf pack` writes into
`<bundle-dir>`.

The bundle is a specific instantiation of the broader Cognition
Model Package (CMP) format defined at
[`cognition-model-package-format.md`](cognition-model-package-format.md);
that spec is authoritative for the wider `.cognition` shape produced
by `cognitionc pack`.  This doc describes the narrower subset
`cognition-hf pack` emits directly from an HF card.

## Directory layout

`cognition-hf pack <card-dir> --repo <r> --into <bundle-dir>` populates
`<bundle-dir>` with:

    <bundle-dir>/
      manifest.json                    (ImportPlan JSON — see below)
      config.json                      (fetched from HF)
      preprocessor_config.json         (fetched, if the plan lists it)
      tokenizer.json                   (fetched, if the plan lists it)
      generation_config.json           (fetched, Generate-only)
      model.safetensors                (fetched — the weight artifact)
      composed/
        pipeline.wasm                  (the composed wasm component)

The exact top-level files depend on which artifacts the plan's
capability-specific `plan_artifacts`
([`crates/cognition-huggingface/src/plan.rs`](../../crates/cognition-huggingface/src/plan.rs))
enumerates.  Every artifact goes through the `xet_fetch` transport
and lands at `<bundle-dir>/<artifact.path>` — see
[`ImportPlan::to_fetch_commands`](../../crates/cognition-huggingface/src/plan.rs).

`composed/pipeline.wasm` is the output of `scripts/compose-hf.sh`,
relocated from its transient staging path `dist/<slug>.composed.wasm`
into the bundle by `cmd_pack` step 5
([`crates/cognition-huggingface/src/bin/cognition_hf.rs`](../../crates/cognition-huggingface/src/bin/cognition_hf.rs)).

## `manifest.json` shape

`manifest.json` is the pretty-printed
[`ImportPlan`](../../crates/cognition-huggingface/src/plan.rs) serde
serialization.  Fields:

- **`source`** — `HuggingfaceSource { repo, revision, pipeline_tag }`.
  The `<owner>/<name>` and `<rev>` the plan was built from.
  `pipeline_tag` is the HF `config.json` field when present.

- **`capability`** — the `SemanticCapability` variant name (one of
  `Transcribe` | `Embed` | `Classify` | `Detect` | `Ner` | `Generate` |
  `Recognize`) as defined at
  [`crates/cognition-huggingface/src/lib.rs`](../../crates/cognition-huggingface/src/lib.rs).

- **`runtime_component`** — the Cognition-side guest crate name
  (`whisper-transcribe-component`, `embed-component`,
  `cognition-vit-component`, …).  Its release wasm builds to
  `target/wasm32-wasip1/release/<snake_case>.wasm`.

- **`wit_world`** — the WIT interface the composed pipeline exports
  (e.g. `tegmentum:ai/transcribe`).  Downstream tooling uses this
  to verify the composed artifact's boundary.

- **`plugs`** — a `Vec<PlugSpec>`.  Each entry:

    {
      "name": "inference-provider",              // wac plug LHS
      "satisfier_crate": "inference-provider-ort", // Some → auto-plug at compose time
      "required_interface": "tegmentum:ai/inference"  // informational
    }

  `satisfier_crate: null` means the plug is per-model (a stringcheese
  tokenizer wasm the caller supplies via `--extra-plug`) or
  host-provided (`tegmentum:ai/cancel`, `tesseract:ocr/run` — resolved
  at runtime by the composed-host, not at compose).

- **`artifacts`** — a `Vec<ArtifactSpec>`.  Each entry:

    {
      "runtime": "weights",                       // slot name
      "path": "model.safetensors",                // filename inside the HF repo tree
      "precision": "float32"                      // from card.config.torch_dtype
    }

  Slot names today: `weights`, `tokenizer`, `preprocessor`, `config`,
  `generation-config`.  Additional slots may land per capability.

- **`preprocessor`** — `Option<PreprocessorSpec>`, tagged enum with
  `kind: "audio"` (Whisper mel-spectrogram parameters) or
  `kind: "image"` (ViT/CLIP mean+std+size).  Absent for text-only
  capabilities.

- **`tokenizer`** — `Option<TokenizerSpec>` carrying the HF
  `tokenizer_class` + max length + special-token strings.  Absent
  for capabilities that don't tokenize (Classify, Detect).

The shape round-trips through `serde_json::from_str::<ImportPlan>`;
[`cmd_fetch`](../../crates/cognition-huggingface/src/bin/cognition_hf.rs)
reads it back verbatim, and any downstream tool that wants the plan
without re-parsing the card can do the same.

## Bundle nesting for two-bundle capabilities

Transcribe (whisper) is the current only case: the guest calls two
distinct `inf::load(...)`s.  The runner's WASI preopen puts the bundle
root at `/models`; the two-bundle layout underneath is what
`inference-provider-ort` resolves against the `INFLECT_MODEL_DIR`
(default `/models`) + the load-name:

    <runner-model-dir>/
      whisper-encoder/               (guest's `load("whisper-encoder")`)
        model.onnx
        config.json
        preprocessor_config.json
        generation_config.json
      whisper-decoder/               (guest's `load("whisper-decoder")`)
        model.onnx
        config.json
        preprocessor_config.json
        generation_config.json

This is the **runtime** layout — what `whisper-composed-host`'s
`--model-dir` expects.  `cognition-hf pack`'s bundle layout is
flatter (weights land at the bundle root); a follow-up slice needs
to teach `pack` to fan out per-bundle for the whisper (and future
two-bundle) shape.  Today the caller relayouts the weight tree by
hand before invoking the runner — see the walkthrough's Step 3.

## Compatibility with `cognitionc pack`

`cognitionc pack` (at `~/git/xet-wasm/crates/cognitionc/`) produces
the canonical `.cognition` archive shape documented in
[`cognition-model-package-format.md`](cognition-model-package-format.md).
`cognition-hf pack` produces a **directory** that overlaps the
`.cognition` shape's uncompressed form:

- `manifest.json` — CMP §Manifest.  Structurally different: CMP's
  manifest has `manifest-version`, `name`, `version`, `task`,
  `runtimes`, `provenance`; `cognition-hf`'s is a serialized
  `ImportPlan`.  Both point at the same underlying artifacts.
- `composed/pipeline.wasm` — same location, same purpose.
- Weight artifacts — same names, same layout.

Bridging the two shapes (so `cognitionc pack` can consume a
`cognition-hf pack` output directory, or vice-versa) is a follow-up
slice — noted in
[`cognition-huggingface-importer.md`](cognition-huggingface-importer.md).
Today the operator picks one tool or the other; the bundles aren't
interchangeable without a manual rewrite of `manifest.json`.
