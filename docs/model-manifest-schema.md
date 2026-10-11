# Model manifest — WIT record with JSON encoding

The **WIT record `model-manifest` (defined in `wit/inference.wit`) is the authoritative shape** for a model bundle's self-description. JSON is one on-disk encoding among several the canonical ABI would accept (CBOR, MessagePack, canonical-ABI-encoded bytes in a `.wasm` custom section, ...).

Callers get the manifest as a typed record via `model.manifest() -> option<model-manifest>`; the provider component reads whatever encoding the bundle carries and produces the WIT record. The JSON encoding described in §5 is what the in-tree providers read today because bundles ship `manifest.json` on disk — but the WIT is what everything downstream sees.

## 1. Motivation

At present a caller who wants to invoke `tegmentum:ai/inference.invoke(model, "encoder", inputs)` on Inflect's ONNX encoder has to know — from a separate model card, README, or handwritten constant table — that the graph wants:

- `tokens`: `(1, token_count) int64` phoneme IDs
- `lengths`: `(1,) int64`
- `length_scale`: `f32` scalar

and returns `m_p_expanded, logs_p_expanded, y_mask` — with the caller then doing `z_p = m + noise * exp(logs) * variation` in application code (seeded RNG for noise) before invoking the decoder graph with `(z_p, y_mask) -> waveform`. Nano additionally accepts an optional `noise_scale_w` encoder input the caller detects by checking `input-names`.

None of this was discoverable from the WIT surface until the manifest landed. Every consumer re-derived the same knowledge from the same README, and every provider (`inference-provider-ort`, `inference-provider-tvm`) hardcoded the same slot list at build time.

**Two categories of "what the caller needs to know":**

1. **Graph-level slots** — the tensors the ONNX/TVM graph actually accepts and returns. Dtype + shape + role. Modelled as `graphs: list<tuple<string, graph-schema>>` in the WIT `model-manifest`; `graph-schema.inputs` / `.outputs` are `list<tensor-spec>` each.
2. **Provider-level parameters** — knobs the provider component (`inference-provider-inflect`) applies at composition boundaries, not slots on any single graph. Inflect's `variation` and `seed` fall here: they parameterize the `z_p = m + noise * exp(logs) * variation` step that runs *between* encoder and decoder graphs. Modelled as `tts-domain.provider-parameters: list<provider-parameter>` in the domain block.

The manifest carries both, typed. §5 covers the JSON encoding of each.

## 2. WIT — the authoritative shape

Every field mentioned in this doc lives in `wit/inference.wit`. Summary:

```wit
enum task {
    text-to-speech, text-embedding,
    image-classification, object-detection,
    generic-inference,
}

record provenance {
    source: option<string>, license: option<string>,
    authors: list<string>, citation: option<string>,
}

record asset {
    path: string, role: string,
    runtime: option<string>, graph: option<string>,
    sha256: option<string>, size: option<u64>,
}

record provider-parameter {
    name: string, dtype: element-type,
    role: option<string>, doc: option<string>,
    default: option<tensor-data>,
}

record tts-domain {
    sample-rate: u32, channels: u32,
    hop-length: option<u32>, inter-channels: option<u32>,
    phonemizer: option<phonemizer-config>,
    voices: option<list<string>>,
    provider-parameters: list<provider-parameter>,
}

record embedding-domain {
    dimensions: u32, matryoshka-dimensions: list<u32>,
    similarity: string, max-sequence-length: u32,
    pooling: string, normalize: string,
    prefix: list<tuple<string, string>>,
    tokenizer: option<tokenizer-config>,
}

// classification-domain, detection-domain — same idea.

variant domain-config {
    tts(tts-domain),
    embedding(embedding-domain),
    classification(classification-domain),
    detection(detection-domain),
    generic,
}

record model-manifest {
    name: string, version: string,
    task: task, runtimes: list<string>,
    provenance: option<provenance>,
    assets: list<asset>,
    graphs: list<tuple<string, graph-schema>>,
    domain: domain-config,
}
```

`graph-schema`, `tensor-spec`, `element-type`, `dim`, `tensor-data` are declared in the same `interface inference`. `provider-parameter.default` reuses `tensor-data` so scalars are just single-element payloads.

**On the `use` of `tensor-data` for defaults:** WIT `tensor-data` carries `float32`, `float16`, `int32`, `int64`, `uint8`, `int8`, and `uint64`. `uint64` exists primarily so Inflect's `seed` provider-parameter default carries through typed rather than being dropped at the WIT boundary. The layer-1 `host:onnx-runtime` / `host:tvm-runtime` variants don't declare it — passing a `uint64` tensor to `invoke()` surfaces `unsupported` at the provider boundary with the offending slot name.

## 3. File layout (JSON encoding)

A model bundle is a directory. Minimum contents for the JSON encoding:

```
inflect-nano/
├── manifest.json      ← JSON encoding of the WIT model-manifest record
├── encoder.onnx
├── decoder.onnx
└── config.json        ← model-family config (VITS hyperparameters, etc.)
```

`manifest.json` is at the root. Paths inside it are relative to the manifest's own directory. The bundle is byte-identical whether shipped as a directory, a tar, a zip, or served over HTTP.

Bundles without a `manifest.json` are legal — `model.manifest()` and `model.schema(graph)` both return `none` and callers fall back to `graphs()`, `input-names(graph)`, and `metadata(key)`.

## 4. `task` enum and layer-3 seams

`task` selects which arm of `domain-config` applies and which layer-3 seam is the natural caller:

| WIT `task` value | Layer-3 interface | `domain-config` arm |
|---|---|---|
| `text-to-speech` | `tegmentum:ai/speech` | `tts(tts-domain)` |
| `text-embedding` | `tegmentum:ai/embed` | `embedding(embedding-domain)` |
| `image-classification` | `tegmentum:ai/vision` | `classification(classification-domain)` |
| `object-detection` | `tegmentum:ai/vision` | `detection(detection-domain)` |
| `generic-inference` | `tegmentum:ai/inference` only | `generic` (no payload) |

Bundles with a task string the parser doesn't recognize get `task: generic-inference` and `domain: generic`.

## 5. JSON encoding

The mapping from WIT to JSON is straightforward — records become objects, variants become tagged objects, options become nullable, lists become arrays. A few conventions are worth calling out:

### 5.1 `dtype`

String matching the WIT `element-type` case name: `"float32"`, `"float16"`, `"int32"`, `"int64"`, `"uint8"`, `"int8"`.

### 5.2 `shape` — polymorphic per entry

Each shape axis is one of:

- A **positive integer** — sugar for the WIT variant `dim::fixed(N)`.
- The **string `"batch"`** — WIT `dim::batch`.
- **Any other string** — WIT `dim::symbolic(name)`. Repeated names within one graph schema denote the *same* axis size across slots.
- `{"fixed": N}` — explicit form of the integer sugar, for tools that prefer uniform object encoding.

`"shape": []` is a scalar. `"shape": ["batch"]` is a 1-D per-batch value.

### 5.3 `default` — tensor-data with a single-key wrapper

Applies to `optional: true` inputs and `provider-parameters[i].default`. The value is a single-key object whose key is the element-type name and whose value is a list of that type's values:

- `{"float32": [0.667]}` → WIT `tensor-data::float32(list[0.667])`
- `{"int64": [0, 1, 2]}` → WIT `tensor-data::int64(list[0, 1, 2])`
- `{"uint64": [7]}` → WIT `tensor-data::uint64(list[7])`

Scalars are single-element payloads; the shape is implicit.

### 5.4 `domain` — task-tagged

JSON has `task` at the top level and a flat `domain` object with task-specific fields. The parser reads task first, then decodes `domain` against the corresponding record shape. Unknown task → `domain-config::generic` regardless of what's in the JSON `domain` field.

### 5.5 Worked example — Inflect Nano (ONNX)

```jsonc
{
  "manifest-version": "1",
  "name": "inflect-nano",
  "version": "2",
  "task": "text-to-speech",
  "runtimes": ["onnx"],

  "provenance": {
    "source": "https://huggingface.co/owensong/Inflect-Nano-v2",
    "license": "Apache-2.0",
    "authors": ["Owen Song"],
    "citation": "Kim et al., VITS (2021)"
  },

  "assets": [
    { "path": "encoder.onnx", "runtime": "onnx", "graph": "encoder", "role": "model-weights" },
    { "path": "decoder.onnx", "runtime": "onnx", "graph": "decoder", "role": "model-weights" },
    { "path": "config.json",  "role": "config" }
  ],

  "graphs": {
    "encoder": {
      "inputs": [
        { "name": "tokens",       "dtype": "int64",   "shape": ["batch", "token_count"], "role": "phoneme-ids" },
        { "name": "lengths",      "dtype": "int64",   "shape": ["batch"],                "role": "sequence-length" },
        { "name": "length_scale", "dtype": "float32", "shape": [],                       "role": "hyperparameter" },
        { "name": "noise_scale_w","dtype": "float32", "shape": [], "optional": true,
          "default": { "float32": [0.8] },
          "doc": "Only present on Nano." }
      ],
      "outputs": [
        { "name": "m_p_expanded",    "dtype": "float32",
          "shape": ["batch", { "fixed": 128 }, "frame_count"], "role": "latent-mean" },
        { "name": "logs_p_expanded", "dtype": "float32",
          "shape": ["batch", { "fixed": 128 }, "frame_count"], "role": "latent-log-scale" },
        { "name": "y_mask",          "dtype": "float32",
          "shape": ["batch", { "fixed": 1 }, "frame_count"],   "role": "frame-mask" }
      ]
    },
    "decoder": {
      "inputs": [
        { "name": "z_p",    "dtype": "float32",
          "shape": ["batch", { "fixed": 128 }, "frame_count"], "role": "latent-representation",
          "doc": "z_p = m_p_expanded + noise * exp(logs_p_expanded) * variation, computed by the provider." },
        { "name": "y_mask", "dtype": "float32",
          "shape": ["batch", { "fixed": 1 }, "frame_count"],   "role": "frame-mask" }
      ],
      "outputs": [
        { "name": "waveform", "dtype": "float32",
          "shape": ["batch", { "fixed": 1 }, "sample_count"],  "role": "audio-mono" }
      ]
    }
  },

  "domain": {
    "sample-rate": 24000,
    "channels": 1,
    "hop-length": 256,
    "inter-channels": 128,
    "phonemizer": { "language": "en-us", "backend": "espeak-ng" },
    "voices": null,

    "provider-parameters": [
      { "name": "variation", "dtype": "float32", "role": "z-p-noise-scale",
        "doc": "Multiplier on the noise added at z_p construction. 0 = deterministic mean output.",
        "default": { "float32": [0.667] } },
      { "name": "seed", "dtype": "uint64", "role": "rng-seed",
        "doc": "Seed for the mulberry32 RNG used to draw z_p noise.",
        "default": { "uint64": [0] } }
    ]
  }
}
```

Same symbolic name across slots asserts axis-size equality: `frame_count` appears on encoder outputs and decoder inputs, meaning the decoder's `frame_count` must match what the encoder produced.

## 6. Alternative encodings

The WIT record is the authoritative shape; JSON is one encoding. Other viable ones:

- **Canonical ABI** — the component model's own serialization. A bundle could ship a `manifest.canon` file with the raw canonical-ABI-encoded bytes; the provider would use `wasmparser`-style decoding instead of `serde_json`. Zero mapping loss.
- **CBOR / MessagePack** — a `manifest.cbor` for smaller on-disk footprint and faster parse. Same field mapping as JSON.
- **Wasm custom section** — a bundle that IS a component could carry the manifest bytes in a custom section named `tegmentum:model-manifest`, following the ADR-0001 provider-manifest convention.

Providers pick a decoder based on what the bundle carries. The current in-tree providers only support JSON because that's what all in-tree bundles ship; adding CBOR is a ~50-line addition.

## 7. Lifecycle

**Authoring**: bundle author writes `manifest.json` alongside model artifacts (or whichever encoding they prefer). A `wasmcm-tools manifest lint <dir>` command (not yet built) would validate WIT-conformance + hash consistency. Bundles without a manifest still work — providers fall back to `input-names` / `metadata` and `manifest()` returns `None`.

**Loading**: on `inference.load(name)`, the provider resolves the bundle location, reads whichever manifest encoding it finds, and parses into the WIT `model-manifest` record. ONNX's declared input/output shapes are treated as authoritative on dtype and structural shape when reconciliation lands (§8); the manifest is authoritative on `role`, `doc`, `optional`, and symbolic dim names.

**Serving**: `model.manifest()` returns the full record. `model.schema(graph)` returns just that graph's schema (shorthand for `manifest()?.graphs.iter().find(...)`). `model.metadata("manifest.json")` still works for callers that want the raw bytes.

**Composition**: a provider that composes multiple graphs (Inflect's encoder→decoder) reads the manifest once and knows how to route `z_p` from encoder-output-processing to decoder input by matching `role: "latent-representation"` — the manifest is what turns two ONNX files into a coherent pipeline without hardcoding either graph's name in provider code.

## 8. Not yet: ONNX-vs-manifest reconciliation

`host:onnx-runtime` doesn't expose native shape/dtype introspection today (only input/output names). When it does, the provider's `schema()` and `manifest()` impls will:

1. Read the manifest → get the caller-facing schema (with roles, docs, symbolic dims).
2. Introspect the loaded ONNX session → get the ground-truth structural signature (dtype, fixed dims).
3. Reconcile: manifest's `dtype` must equal ONNX's; manifest's `fixed(N)` must equal ONNX's fixed value; manifest's `symbolic(name)` may correspond to ONNX's symbolic dim name or an unlabeled dynamic axis.
4. Return the merged view — manifest's semantics + ONNX's ground-truth structure.

Dtype or fixed-shape mismatch is a load-time error — manifest and model disagree, someone must fix one of them.

TVM has no native introspection, so no reconciliation applies there; the manifest is the sole source.

## 9. In-tree bundles

Manifests exist for all in-tree bundles (see `/Users/zacharywhitley/git/cognition-models/`, commit `d00ecbc`):

| Bundle | Task | Runtime | Notes |
|---|---|---|---|
| `yolov8n/` | `object-detection` | onnx | Fixed 640×640 NCHW; 8400-anchor YOLO decode |
| `e5-small-v2/` | `text-embedding` | onnx | 384-dim, mean pool + L2 |
| `nomic-embed-text-v1.5/` | `text-embedding` | onnx | 768-dim, Matryoshka-tunable |
| `inflect-tvm/nano/arm64-apple-darwin/` | `text-to-speech` | tvm | 128 inter-channels, TVM Relax VM tuned |
| `inflect-tvm/micro/arm64-apple-darwin/` | `text-to-speech` | tvm | 192 inter-channels, TVM Relax VM |

No inflect-nano ONNX manifest yet — the ONNX weights live in `~/git/inflect-tts/inference-nodejs/models/nano/` (downloaded from HF), not in `cognition-models/`. Will land wherever those weights get canonicalized.

## 10. Open questions

- **Manifest version negotiation.** `manifest-version: "1"` is a bare string. Structured `major.minor.patch` deferred — bundles are point-in-time artifacts, not APIs. A parser that sees `"2"` and doesn't know how to read it should fall through to `manifest() -> None`.
- **Signed manifests.** The `provenance` block is unsigned. Detached-signature approach deferred.
- **Multi-runtime bundles.** A bundle with both `encoder.onnx` and `encoder.tvm.so` (Inflect already ships this way in `~/git/cognition-models/inflect-tvm/` for TVM, and via `inflect-tts` for ONNX) needs one manifest that covers both. `runtimes: ["onnx", "tvm"]` + per-asset `runtime` field handles it structurally; end-to-end validation deferred to when a unified inflect bundle actually exists.
- **Streaming outputs.** For future TTS models that stream mel frames, the schema would need to mark an output as streaming. Deferred — no in-tree bundle does this yet.
- **Quantization variants.** Currently modelled as two separate bundles (`inflect-nano` vs `inflect-nano-int8`). Revisit if bundle authors push back.
