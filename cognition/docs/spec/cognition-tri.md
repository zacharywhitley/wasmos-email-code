# Cognition Semantic Interfaces and Tegmentum Resource Identifiers

- **Status:** Draft (spec review complete). Phases 1–8 all landed 2026-08-29 across xet-wasm + cognition; see the per-phase commit callouts in `~/.claude/…/memory/cognition_tri_spec.md`. §59 phase list is the authoritative implementation checklist; no per-phase status markers there because every phase in it is shipped.
- **Canonical home:** `docs/spec/cognition-tri.md` in this repo
- **Version:** 0.1 (2026-08-29 — first amended draft)
- **Supersedes:** the ad-hoc `model://ns/name@rev` scheme in the
  existing xet-wasm cognition-* crates. Migration path described
  inline in each affected section.

---

## 0. Amendments log

This is the first amended draft. Nine architectural decisions
were folded into the original text after review:

| # | Section(s) | Decision |
|---|---|---|
| A | §50 | Crate naming: coalesce with existing xet-wasm `cognition-*` crates; ADD `cognition-id`, `cognition-pipeline`, `cognition-runtime` alongside `cognition-model` / `cognition-manifest` / `cognition-resolver` / `cognition-store` / `cognition-certification` / `cognition-xet` / `cognition-xet-cas`. |
| B | §13, §67 Rule 4 | Rule 4 applies to **model** identity only. Implementations MAY carry engine / precision / target in their names. |
| C | §16, §56 | Capability TRI is a **stable string alias** (no digest at the capability-TRI layer). WIT contract version evolves independently. Manifests declare BOTH `capabilities: [teg:capability/…]` and `wit-imports: [cognition:…@…]`. |
| D | §7, §32 | `@version` refs MUST be immutable once published. Registries enforce; lockfiles MAY store either `@version` or `@digest`. |
| E | §29-31 | Constraints are a closed enum of typed fields wrapped in `constraint<T>` = variant `{ require(T), prefer(T) }` for hard/soft distinction. No extension bag. |
| F | §26-28 | Preprocessors and postprocessors ARE full capability components with typed WIT surfaces. Pipeline runtime chains them by type-matching. |
| G | §25, §65 | WIT tensor surface stays `list<u8>`. Canonical codec MAY emit `TAG_LIST_U8_VIEW` / `LIST_F32_VIEW` / `LIST_S64_VIEW` zero-copy views as byte-identical transport fast paths for homogeneous lists. |
| H | §21 | Detection coords are **normalized to original-image space** (not padded/resized model-input space). Postprocessor absorbs the letterbox / resize un-mapping. |
| I | this file | Spec lives at `docs/spec/cognition-tri.md` in cognition. |

Section numbering matches the original spec verbatim so historical
references stay valid. Sections touched by an amendment carry an
**[Amended §X]** callout at the bottom.

---

# 1. Purpose

Cognition provides a runtime-independent component architecture for executing machine-learning models through stable semantic interfaces.

The system deliberately separates:

1. **What an application wants to accomplish**
2. **What model provides that capability**
3. **How that model is packaged**
4. **Which inference engine executes it**
5. **Where immutable model artifacts are stored and retrieved**

Applications should normally interact with capabilities such as:

* transcribe audio
* recognize text
* embed text
* classify an image
* detect objects
* segment an image

Applications should not normally need to know whether a capability is implemented using ONNX Runtime, TVM, ExecuTorch, LiteRT, or another inference engine.

Cognition currently supports or is intended to support:

* ONNX Runtime
* TVM
* ExecuTorch
* LiteRT

These engines form the execution substrate. They are not the primary Cognition API.

The core architectural principle is:

> Models are content-addressed implementations of semantic capabilities.

---

# 2. Design Goals

Cognition SHALL:

* expose semantic capability interfaces rather than engine-specific APIs;
* provide a generic inference API as an escape hatch;
* support interchangeable inference engines;
* identify immutable resources by cryptographic digest;
* distinguish logical names from immutable identities;
* allow one logical model to have multiple executable representations;
* explicitly represent preprocessing and postprocessing;
* make pipelines inspectable and composable;
* permit capability-based model resolution;
* support deterministic model distribution and caching;
* avoid embedding incidental implementation details in model names;
* support local, browser, server, and distributed WasmOS execution;
* expose model and package metadata as read-only information;
* support models packaged as WebAssembly components;
* make model compatibility machine-readable;
* permit applications to pin exact implementations where reproducibility is required.

Cognition SHALL NOT require Hugging Face repository naming conventions, ONNX file names, TensorFlow naming conventions, or other ecosystem-specific identifiers to become part of application-level contracts.

---

# 3. Architectural Layers

The Cognition architecture has four principal layers.

```text
┌──────────────────────────────────────────────┐
│           Semantic Capability APIs           │
│                                              │
│ transcribe / recognize / detect / classify   │
│ embed / segment / generate / rerank / ...    │
└───────────────────────┬──────────────────────┘
                        │
┌───────────────────────▼──────────────────────┐
│          Cognition Model / Pipeline Layer     │
│                                              │
│ resolution                                   │
│ preprocessing                                │
│ model invocation                             │
│ postprocessing                               │
│ metadata                                     │
└───────────────────────┬──────────────────────┘
                        │
┌───────────────────────▼──────────────────────┐
│          Generic Inference Interface          │
│                                              │
│ tensors / named inputs / named outputs        │
└───────────────────────┬──────────────────────┘
                        │
       ┌────────────────┼─────────────────┐
       │                │                 │
       ▼                ▼                 ▼
      ORT              TVM          ExecuTorch
                                           │
                                           ▼
                                        LiteRT
```

Inference engines remain independently usable, but applications SHOULD prefer semantic interfaces whenever one exists.

---

# 4. Terminology

## 4.1 Capability

A **capability** describes an operation in application terms.

Examples:

```text
transcribe
recognize-text
detect-objects
embed-text
classify-image
segment-image
rerank
```

A capability is independent of any particular model or engine.

---

## 4.2 Model

A **model** represents the conceptual trained model.

Examples:

```text
Whisper Small
MobileNet V3
all-MiniLM-L6-v2
SAM2
```

A logical model may have many serialized or compiled implementations.

---

## 4.3 Artifact

An **artifact** is an exact immutable binary or data object.

Examples:

* ONNX weights
* `.tflite` / LiteRT model
* ExecuTorch `.pte`
* TVM compiled module
* tokenizer vocabulary
* preprocessing configuration
* WebAssembly component
* shard of a distributed model package

Artifacts are identified by cryptographic digest.

---

## 4.4 Implementation

An **implementation** binds a model to sufficient execution machinery to provide one or more capabilities.

An implementation may contain:

* preprocessing (as a preprocessor capability component — see §4.5 and §F amendment in §26)
* model artifact
* tokenizer
* inference engine requirements
* postprocessing (as a postprocessor capability component — see §4.5 and §F amendment in §26)
* labels
* decoder
* configuration

An implementation is itself a resource with a TRI. Because
implementations are engine-specific by definition, implementation
TRIs MAY carry engine / precision / target in their names (this
is the §B amendment; contrast with the model-identity rule in
§13).

---

## 4.5 Pipeline

A **pipeline** composes multiple processing stages into a semantic capability.

Example:

```text
audio
  ↓
decode
  ↓
resample
  ↓
log-Mel features
  ↓
Whisper
  ↓
token decoding
  ↓
timestamp reconstruction
  ↓
transcript
```

A pipeline may itself be packaged as a WebAssembly component.

Each stage is itself a capability component with a typed WIT
surface (§F amendment). The pipeline runtime chains stages by
matching output types to input types — invalid connections are
rejected at the type layer, not at runtime.

---

## 4.6 Resource

A **resource** is anything addressable by the Tegmentum Resource Identifier system.

Resources may include:

* models
* artifacts
* implementations
* pipelines
* tokenizers
* preprocessors
* postprocessors
* datasets
* capabilities
* label sets
* model manifests

---

# 5. Tegmentum Resource Identifier

## 5.1 Name

The canonical identifier scheme SHALL be called the:

**Tegmentum Resource Identifier**

Abbreviation:

**TRI**

URI-style scheme:

```text
teg:
```

---

# 6. TRI Syntax

The canonical form is:

```text
teg:<kind>/<namespace>/<name>[@<version-or-digest>]
```

Examples:

```text
teg:model/openai/whisper-small
teg:model/openai/whisper-small@v1
teg:model/openai/whisper-small@sha256:012345...
```

Other examples:

```text
teg:artifact/openai/whisper-small-onnx@sha256:...
teg:implementation/openai/whisper-small-ort@sha256:...
teg:pipeline/openai/whisper-transcribe@sha256:...
teg:tokenizer/openai/whisper@sha256:...
teg:capability/cognition/transcribe
```

---

# 7. Logical Reference vs Immutable Identity

TRI explicitly distinguishes two concepts.

## 7.1 Logical Reference

Example:

```text
teg:model/openai/whisper-small
```

This is a human-friendly, resolvable reference.

Its resolution MAY change over time.

---

## 7.2 Versioned Reference

Example:

```text
teg:model/openai/whisper-small@v3
```

This refers to a named version.

**[Amended §D]** Named versions MUST be immutable once published.
A registry that accepts a new artifact under a previously-published
`@version` label is in violation of this specification. Consumers
MAY therefore trust `@v3` as strongly as `@sha256:…` for
reproducibility, provided the resolving registry is trusted to
enforce this rule.

The trust chain is explicit:

- Digest-qualified TRIs are self-verifying — the caller checks
  the digest against fetched bytes and needs no trust in the
  registry.
- Version-qualified TRIs require trust in the registry to have
  enforced immutability at publish time. Lockfiles that store
  `@version` refs inherit that trust; lockfiles that require zero
  registry trust SHOULD pin `@digest` instead.

---

## 7.3 Content Identity

Example:

```text
teg:model/openai/whisper-small@sha256:8b72...
```

A digest-qualified TRI MUST resolve permanently to the same resource content.

This is the canonical form for:

* reproducibility
* caching
* distributed storage
* security verification
* attestations
* lockfiles
* deployment manifests

**[Amended §D]** Digest-qualified refs remain the ONLY form
whose reproducibility guarantee does not depend on trusting the
resolving registry to enforce §7.2 immutability. High-security
lockfiles SHOULD prefer digest-qualified TRIs; convenience-
oriented lockfiles MAY use version-qualified TRIs where registry
trust is established.

---

# 8. Digest Syntax

Initial implementations SHALL support:

```text
sha256
```

The syntax SHALL permit additional algorithms:

```text
sha512
blake3
```

Example:

```text
teg:artifact/openai/whisper-small@blake3:...
```

Internally, digests SHOULD use a structured representation rather than parsing free-form strings repeatedly.

Example WIT:

```wit
enum digest-algorithm {
    sha256,
    sha512,
    blake3,
}

record digest {
    algorithm: digest-algorithm,
    value: list<u8>,
}
```

The existing `cognition-manifest::Digest` type already implements
this shape (serializing as `"algo:hex"` via `collect_str`). The
`cognition-id` crate (§50) SHALL reuse `cognition-manifest`'s
`Digest` rather than defining a parallel type.

---

# 9. Resource Kinds

Initial resource kinds SHOULD include:

```text
model
artifact
implementation
pipeline
tokenizer
preprocessor
postprocessor
dataset
labels
capability
manifest
```

Resource kinds SHALL be extensible.

Unknown kinds SHOULD be preserved by parsers even if they cannot be interpreted semantically.

---

# 10. TRI Parsing Rules

The TRI parser SHALL:

* reject malformed schemes;
* reject empty resource kinds;
* reject empty names;
* normalize percent encoding;
* preserve case where resource names are case-sensitive;
* prohibit directory traversal semantics;
* prohibit implicit network access during parsing;
* distinguish a digest from a human version;
* support round-trip serialization.

Parsing SHALL NOT resolve the identifier.

Parsing:

```text
string → structured TRI
```

Resolution:

```text
TRI → resource metadata/artifact
```

These are separate operations. Parsing lives in the pure
`cognition-id` crate (§50); resolution lives in `cognition-resolver`,
which has network + filesystem access.

---

# 11. Suggested WIT Representation

```wit
record resource-id {
    kind: string,
    namespace: string,
    name: string,
    revision: option<revision>,
}

variant revision {
    version(string),
    digest(digest),
}
```

A higher-level constructor MAY accept the textual `teg:` syntax.

---

# 12. External Identifiers

Resources SHOULD permit external aliases.

Example:

```text
hf:openai/whisper-small
https://huggingface.co/openai/whisper-small
```

These are aliases, not canonical Cognition identity.

Metadata might contain:

```json
{
  "id": "teg:model/openai/whisper-small@sha256:...",
  "aliases": [
    "hf:openai/whisper-small"
  ]
}
```

Resolvers MAY understand:

* Hugging Face references (already implemented in
  `cognition-resolver` via `HuggingfaceOrigin`)
* OCI references
* HTTP URLs
* local files
* WasmOS resource names

but SHOULD convert them into a resolved TRI whenever possible.

The existing `model://ns/name@rev` scheme SHALL be treated as an
alias for `teg:model/ns/name@rev` during migration; a
`cognition-id::compat` module SHOULD provide bidirectional
conversion so callers can migrate at their own pace.

---

# 13. Why Engine Information Is Not Part of Model Identity

The following form SHOULD NOT be used **for models**:

```text
teg:model/openai/whisper-small-onnx-fp16-webgpu
```

It conflates:

* conceptual model
* serialization format
* precision
* runtime
* target hardware

**[Amended §B]** Instead, split the concerns across two TRIs:

```text
model:
  teg:model/openai/whisper-small

implementation:
  teg:implementation/tegmentum/whisper-small-webgpu@sha256:...

artifact:
  teg:artifact/tegmentum/whisper-small-onnx@sha256:...

engine:
  ort

device:
  webgpu

precision:
  fp16
```

The **model** TRI carries only the conceptual identity. The
**implementation** TRI MAY carry engine / precision / target in
its name because an implementation is engine-specific by
definition — an ORT implementation and a TVM implementation of
the same model are genuinely different resources with different
identities.

This is a narrowing of the original rule to models only. The
implementation metadata record (§15) still carries engine / target
/ precision as structured fields; the implementation name is a
convenience for humans, and the structured fields are the source
of truth for resolvers.

---

# 14. Model Metadata

Every model SHALL expose immutable metadata.

Suggested model metadata:

```wit
record model-metadata {
    id: resource-id,
    name: string,
    family: option<string>,
    description: option<string>,
    architecture: option<string>,
    parameters: option<u64>,
    license: option<string>,
    source: option<string>,
    capabilities: list<resource-id>,
    tags: list<string>,
}
```

Metadata SHOULD be returned through read-only methods.

The `capabilities` field lists the capability TRIs (§16) this
model implements. It is the machine-readable answer to "what can
this model do?" and drives capability-based resolution (§29).

---

# 15. Implementation Metadata

Implementation metadata SHALL describe executable realization.

```wit
record implementation-metadata {
    id: resource-id,
    model: resource-id,
    artifacts: list<resource-id>,
    capabilities: list<resource-id>,
    runtime: runtime-requirement,
    precision: option<precision>,
    targets: list<execution-target>,
}
```

Possible execution targets:

```wit
enum execution-target {
    cpu,
    gpu,
    webgpu,
    npu,
}
```

Runtime requirements might include:

```text
cognition:ort
cognition:tvm
cognition:executorch
cognition:litert
```

The `runtime`, `precision`, and `targets` fields are the
authoritative source of truth for resolver matching (§B
amendment). The implementation's *name* may mention engine or
target as a human convenience, but resolvers MUST NOT parse names
to determine capabilities — they MUST read these fields.

---

# 16. Capability Identity

Capabilities SHOULD themselves have TRI identifiers.

Examples:

```text
teg:capability/cognition/transcribe
teg:capability/cognition/embed-text
teg:capability/cognition/detect-objects
```

**[Amended §C]** Capability TRIs are stable string aliases in a
curated registry. They do NOT carry digests or version qualifiers
at the TRI layer. They are the stable identity of a semantic
capability across all WIT contract revisions that implement it.

The WIT interface that implements the capability lives on its
own version track (§56):

```text
teg:capability/cognition/transcribe        ← stable identity
cognition:transcribe@1.0.0                 ← WIT contract v1
cognition:transcribe@1.1.0                 ← additive v1 revision
cognition:transcribe@2.0.0                 ← breaking v2
```

A manifest that declares "this component provides transcription"
SHALL declare BOTH:

```yaml
capabilities:
  - teg:capability/cognition/transcribe

wit-imports:
  - cognition:transcribe@^1.0.0
```

The capability TRI answers "what does it do?"; the WIT import
answers "against what contract shape?". Resolvers match on
capability TRI; component instantiation matches on WIT contract
version.

Capability TRIs are curated — new capability slugs are added by
spec amendment, not by any random publisher. This is the
narrowest legal namespace in the TRI system and its rate of
change should be very low. The initial capability set is listed
in §17.

---

# 17. Semantic Interfaces

The initial Cognition interface set SHOULD focus on common, stable capabilities.

Recommended first interfaces (each pairs a capability TRI with an
initial WIT contract):

| Capability TRI | Initial WIT contract |
|---|---|
| `teg:capability/cognition/transcribe` | `cognition:transcribe@1.0.0` (§18) |
| `teg:capability/cognition/recognize-text` | `cognition:recognize@1.0.0` (§19) |
| `teg:capability/cognition/embed-text` | `cognition:embed@1.0.0` (§22) |
| `teg:capability/cognition/classify-image` | `cognition:classify@1.0.0` (§20) |
| `teg:capability/cognition/detect-objects` | `cognition:detect@1.0.0` (§21) |

Next:

* segment
* rerank
* generate-text
* synthesize-speech
* translate-speech

---

# 18. Transcription Interface

The transcription API SHOULD expose semantic output rather than raw tokens.

Example:

```wit
record duration {
    nanoseconds: u64,
}

record transcript-segment {
    text: string,
    start: duration,
    end: duration,
    confidence: option<float32>,
}

record transcript {
    text: string,
    language: option<string>,
    segments: list<transcript-segment>,
}
```

Interface:

```wit
interface transcribe {
    transcribe: func(
        audio: audio
    ) -> result<transcript, error>;
}
```

Optional configuration SHOULD use structured options rather than engine-specific parameters.

---

# 19. OCR Interface

```wit
record text-region {
    text: string,
    region: polygon,
    confidence: option<float32>,
}

record recognized-text {
    text: string,
    regions: list<text-region>,
}
```

The interface SHOULD support:

* plain text extraction
* structured regions
* confidence
* spatial position

This allows Tesseract, EasyOCR, OCR transformer models, and future engines to expose a common contract.

---

# 20. Classification Interface

```wit
record classification {
    label: string,
    score: float32,
}

record classify-options {
    top-k: option<u32>,
}

interface classify {
    classify: func(
        input: input,
        options: classify-options,
    ) -> result<list<classification>, error>;
}
```

`top-k` is a structured option (defaulting to `none`, meaning
"return the model's natural distribution"). Implementations
SHOULD honor `top-k` where possible to avoid transmitting full
label distributions across the WIT boundary; implementations MAY
return fewer than `top-k` results when the model's own threshold
already narrows the output.

---

# 21. Detection Interface

Cognition SHALL standardize region representation.

```wit
record bounding-box {
    x: float32,
    y: float32,
    width: float32,
    height: float32,
}

record detection {
    region: bounding-box,
    label: string,
    score: float32,
}
```

**[Amended §H]** Coordinates SHALL be normalized to `[0.0, 1.0]`
of the **original input image** space. Any letterbox padding,
aspect-ratio-preserving resize, or center-crop applied by the
implementation SHALL be un-mapped by the postprocessor (§F
amendment in §26) before the detection is returned. The caller
computes original-image pixel coordinates as:

```text
px_x = detection.region.x * original_input_width
px_y = detection.region.y * original_input_height
```

with no additional un-padding math. This keeps the semantic API
resolution-independent and free of model-plumbing details.
Implementations that cannot un-map (e.g. certain grid-based
detectors on non-square inputs) SHALL return an error rather
than emit padded-space coordinates.

Coordinates outside `[0.0, 1.0]` are a spec violation for this
interface. Detectors that need padded-space output MUST expose
that via an extension interface (§58), not the standard.

---

# 22. Embedding Interface

```wit
record embedding {
    values: list<float32>,
    dimensions: u32,
    model: resource-id,
}
```

A model identifier SHOULD accompany embeddings because embeddings generated by different model spaces are not inherently comparable.

Optional future metadata:

```text
normalization
distance metric
quantization
```

---

# 23. Segmentation Interface

Segmentation SHOULD support multiple mask representations.

Potential forms:

```wit
variant segmentation-mask {
    bitmap(mask-bitmap),
    polygon(list<point>),
    runs(run-length-encoding),
}
```

The semantic API SHOULD not require every model to emit the same internal representation.

---

# 24. Generic Inference Interface

Not every model will initially have a semantic Cognition interface.

Cognition SHALL therefore provide a generic model interface.

```wit
record named-tensor {
    name: string,
    tensor: tensor,
}

interface inference {
    resource model {
        metadata: func() -> model-metadata;

        infer: func(
            inputs: list<named-tensor>
        ) -> result<list<named-tensor>, error>;
    }
}
```

This interface is an escape hatch (§67 Rule 10).

Application developers SHOULD use semantic capability interfaces
where available. The existing `wasi-nn` verbs in cognition
already occupy roughly this niche; the migration path is that
`cognition:inference` becomes the primary generic surface and
`wasi-nn`-shaped consumers wrap it.

---

# 25. Tensor Type

The tensor representation SHALL be runtime neutral.

Example:

```wit
enum element-type {
    f16,
    f32,
    f64,
    i8,
    i16,
    i32,
    i64,
    u8,
    u16,
    u32,
    u64,
    boolean,
}

record tensor-shape {
    dimensions: list<u64>,
}

record tensor {
    element-type: element-type,
    shape: tensor-shape,
    data: list<u8>,
}
```

**[Amended §G]** The WIT surface stays `list<u8>` — that is the
contract every consumer sees. At the transport layer, canonical
codecs (JS-side `web/src/runtime/codec.js`, Rust-side
`wasmcm_runtime_guest::codec`) MAY emit
`TAG_LIST_U8_VIEW` / `TAG_LIST_F32_VIEW` / `TAG_LIST_S64_VIEW`
zero-copy view tags for homogeneous byte / f32 / s64 lists.
These are byte-identical transport fast paths that satisfy the
same `list<u8>` WIT type — they are optimizations, not schema
changes.

For future WIT interfaces, richer types (resource-backed tensors,
GPU handles) may be introduced as new tensor variants; the
`list<u8>` form remains available as the least-common-denominator
transport for portability.

Rationale: initial correctness + portability come first; the
codec fast paths already exist and are proven byte-identical, so
banning them would regress performance for no correctness gain.

---

# 26. Preprocessing and Postprocessing

Cognition SHALL treat preprocessing and postprocessing as explicit stages.

Examples:

```text
image decoding
image resize
image normalization
audio decoding
audio resampling
spectrogram generation
tokenization
NMS
CTC decoding
token decoding
label mapping
```

**[Amended §F]** Preprocessors and postprocessors ARE full
capability components. Each has:

- a TRI identity (`teg:preprocessor/…` / `teg:postprocessor/…`);
- a metadata record analogous to §14 / §15;
- a WIT-typed interface exporting `invoke: func(input) -> result<output, error>`
  (or a capability-specific verb like `normalize:`, `decode:`);
- the same versioning + signing + distribution story as models.

Preprocessor / postprocessor capability WIT is namespaced under
`cognition:pre/*` and `cognition:post/*`:

```wit
package cognition:pre;

interface image-normalize {
    record normalize-config {
        mean: list<float32>,
        std: list<float32>,
        target-size: option<tensor-shape>,
    }
    normalize: func(img: image, cfg: normalize-config)
             -> result<tensor, error>;
}
```

```wit
package cognition:post;

interface yolo-nms {
    record nms-config {
        iou-threshold: float32,
        score-threshold: float32,
        max-detections: option<u32>,
    }
    // Note: raw-detections coords are in padded input space;
    // this function is where the un-padding for §H happens.
    apply: func(raw: raw-detections, cfg: nms-config,
                original-size: tensor-shape)
         -> result<list<detection>, error>;
}
```

Rationale: modeling pre/post as capability components (rather
than as declarative recipes or as inline-only code) is what makes
pipelines actually composable across boundaries — §27 pipeline
graphs become type-checkable executable programs, not just
descriptions.

They MAY be:

* embedded within an implementation component (a shorthand for a
  single-component pipeline);
* represented as independent components (the normal case for
  reusable stages);
* represented as pipeline stages (composed at the pipeline
  runtime).

They SHOULD NOT silently become part of the inference-engine
abstraction.

---

# 27. Pipeline Composition

A semantic capability implementation can be modeled as:

```text
input
 ↓
preprocessor(s)
 ↓
model
 ↓
postprocessor(s)
 ↓
semantic result
```

Example object detection pipeline:

```text
image
 ↓
decode                  ← teg:preprocessor/cognition/image-decode
 ↓
resize                  ← teg:preprocessor/cognition/image-resize
 ↓
normalize               ← teg:preprocessor/cognition/image-normalize
 ↓
YOLO                    ← teg:implementation/…/yolo11n-ort
 ↓
decode boxes + NMS      ← teg:postprocessor/tegmentum/yolo-nms
 ↓
label mapping           ← teg:postprocessor/cognition/label-map
 ↓
detections
```

Cognition SHOULD preserve enough metadata to inspect this graph.

The pipeline runtime (§50 `cognition-pipeline`) chains stages by
matching each stage's output WIT type to the next stage's input
WIT type. Type-incompatible connections SHALL be rejected before
execution starts — pipeline validation is a type-check, not a
runtime failure. This is what §55 (node-based UI) exploits to
reject invalid connections structurally.

---

# 28. Pipeline Manifest

Example conceptual manifest:

```yaml
id: teg:pipeline/tegmentum/yolo-detect@sha256:...

implements:
  - teg:capability/cognition/detect-objects

wit-exports:
  - cognition:detect@^1.0.0

stages:
  - id: teg:preprocessor/cognition/image-decode@sha256:...
  - id: teg:preprocessor/cognition/image-resize@sha256:...
  - id: teg:preprocessor/cognition/image-normalize@sha256:...

  - model:
      id: teg:model/ultralytics/yolo11n@sha256:...
      implementation:
        id: teg:implementation/tegmentum/yolo11n-ort@sha256:...

  - id: teg:postprocessor/tegmentum/yolo-nms@sha256:...
  - id: teg:postprocessor/cognition/label-map@sha256:...
```

The actual canonical serialization SHALL be CBOR (see also the
existing `cognition-manifest` CBOR canonical form). Human-readable
YAML or JSON are tooling formats derivable from the CBOR.

Both `implements` (capability TRI) and `wit-exports` (WIT
contract version) are required per §C amendment.

---

# 29. Capability Resolution

Applications SHOULD be able to request a capability without naming a model.

Conceptually:

```text
resolve(
    capability = teg:capability/cognition/transcribe,
    constraints = {
        language: require("en"),
        max-memory-bytes: require(500_000_000),
        device: prefer(webgpu),
    }
)
```

The resolver returns an implementation satisfying the hard
constraints, ranked by soft constraints.

---

# 30. Resolution Constraints

**[Amended §E]** Constraints are structured, typed, and support
a hard/soft distinction. WIT:

```wit
variant constraint<T> {
    // Hard: candidates that do not match are rejected.
    require(T),
    // Soft: candidates are ranked by how well they match; a
    // non-matching candidate is not rejected.
    prefer(T),
}

record resolve-constraints {
    // Which capability WIT contract version to satisfy. Omitted =
    // resolver picks the newest that satisfies capability + all
    // other constraints.
    wit-contract:       option<constraint<string>>,   // e.g. "cognition:transcribe@^1"

    // Model / implementation pinning (for reproducibility).
    model:              option<constraint<resource-id>>,
    implementation:     option<constraint<resource-id>>,

    // Execution environment.
    engine:             option<constraint<runtime-requirement>>,
    device:             option<constraint<execution-target>>,
    precision:          option<constraint<precision>>,

    // Resource budgets (always hard when set — `prefer` a budget
    // makes no policy sense).
    max-memory-bytes:   option<u64>,
    max-artifact-bytes: option<u64>,
    min-runtime-version: option<string>,

    // Data-locality.
    offline-only:       bool,          // hard; require locally-cached
    cached-preferred:   bool,          // soft; rank cached higher

    // Semantic.
    language:           option<constraint<string>>,   // e.g. "en", "zh-Hans"
}
```

The constraint set is closed. New constraint fields SHALL be
added by spec amendment (with a corresponding minor-version bump
of the resolver's WIT). There is deliberately no `extensions:
list<tuple<string, string>>` bag — silently-ignored unknown keys
are a footgun where a caller thinks they're constraining and the
resolver isn't listening.

Future spec-additive constraints may include:

```text
latency-budget
energy-budget
accuracy-class
privacy-requirement
cost-budget
trust-level
attestation-requirement
```

Adding each of these is a spec change, not a runtime extension.

---

# 31. Resolution Order

Suggested resolver procedure:

1. identify implementations providing the requested capability TRI;
2. filter by the WIT contract constraint (`wit-contract`);
3. reject candidates whose `runtime` / `targets` / `precision` violate `require(…)` constraints;
4. reject candidates whose `max-artifact-bytes` / `max-memory-bytes` budgets are exceeded;
5. if `offline-only` is set, restrict to locally-cached candidates;
6. enforce explicit `model` / `implementation` `require(…)` pins;
7. rank the survivors by soft `prefer(…)` constraints (device match, precision match, engine match, cached-preferred, language match) and policy-defined tiebreakers (prefer smaller artifact, prefer newer implementation);
8. select the top-ranked candidate;
9. resolve every referenced resource to immutable digests;
10. produce a fully-resolved execution plan (§41).

The final execution plan SHOULD contain no unresolved mutable
references.

Ties among top-ranked candidates SHALL be broken deterministically
by lexicographic order of implementation TRI so the same query
always resolves the same way given the same candidate set.

---

# 32. Locking and Reproducibility

Capability resolution is useful during development, but production deployments often require deterministic execution.

Cognition SHOULD support lockfiles.

Example:

```yaml
capability: teg:capability/cognition/transcribe
wit-contract: cognition:transcribe@1.0.0

resolved:
  implementation: teg:implementation/tegmentum/whisper-small@sha256:...
  model: teg:model/openai/whisper-small@sha256:...
  tokenizer: teg:tokenizer/openai/whisper@sha256:...
```

Subsequent executions can skip model selection and execute the exact locked graph.

**[Amended §D]** Lockfiles MAY store either `@version` or
`@digest` refs:

- `@digest` refs are self-verifying and require zero registry
  trust at execution time. This is the strongest reproducibility
  guarantee. High-security deployments SHOULD prefer this form.
- `@version` refs are safe when the resolving registry is trusted
  to have enforced the §7.2 immutability rule. This is the
  convenience form.

`cognition lock` (§51) SHALL default to `@digest`. A
`--allow-version-pins` flag MAY produce mixed lockfiles for
callers who prefer human-readable version references over hex.

Locked execution SHALL NOT consult any registry for resolution;
all refs in the lockfile MUST be dereferenceable from CAS +
transport alone.

---

# 33. Resource Resolution

A TRI resolver converts:

```text
logical TRI
```

into:

```text
resolved resource descriptor
```

Example:

```text
teg:model/openai/whisper-small
```

may resolve to:

```text
teg:model/openai/whisper-small@sha256:abc...
```

The resolved descriptor SHOULD include:

```text
digest
size
media type
locations
dependencies
signature information
```

---

# 34. Storage and Distribution

TRI SHALL NOT imply a single centralized registry.

A resource identified by:

```text
sha256:...
```

may be obtained from:

* local cache (existing `cognition-store` OPFS / native filesystem)
* HTTP
* Hugging Face
* OCI registry
* WasmOS peers (existing `cognition-swarm` iroh transport)
* object storage
* BitTorrent-like swarm
* Xet-backed storage (existing `cognition-xet-cas`)
* enterprise mirror

The digest verifies identity independently of transport.

This allows Cognition's model distribution system to select the most efficient available transport without altering application identifiers.

---

# 35. Cache Semantics

Digest-qualified resources are immutable.

Therefore:

```text
cache key = content digest
```

No traditional cache invalidation is required.

Logical identifiers MAY require resolution refresh:

```text
teg:model/openai/whisper-small
```

but resolved content:

```text
teg:model/openai/whisper-small@sha256:...
```

never changes.

**[Amended §D]** Version-qualified identifiers (`@v3`) are also
immutable under this spec — their cache keys are stable and
resolution-refresh is not required after the first lookup. Only
un-qualified logical identifiers need periodic refresh. This
distinction is essential to Cognition's distributed model caching
architecture.

---

# 36. Sharded Resources

Large artifacts MAY be represented as manifests containing content-addressed shards.

Example:

```text
model artifact
  ↓
manifest
 ├── shard A @ digest
 ├── shard B @ digest
 ├── shard C @ digest
 └── shard D @ digest
```

The top-level artifact digest identifies the complete manifest.

This permits:

* partial caching
* erasure encoding
* peer distribution
* independent shard eviction
* deduplication across models

without changing the resource identity presented to applications.

The existing `cognition-xet` + `cognition-xet-cas` machinery
already implements this pattern for Xet-backed artifacts; the
spec formalization means the same shard-manifest shape MAY be
used by non-Xet backends (HTTP, OCI, swarm).

---

# 37. Model Packages

A model package SHOULD contain sufficient information to execute the model correctly.

Possible contents:

```text
manifest
model artifact(s)
tokenizer
labels
preprocessing description       ← per §F, a preprocessor component ref
postprocessing description      ← per §F, a postprocessor component ref
capabilities
runtime constraints
metadata
license
source provenance
```

A package itself SHALL receive a TRI.

Example:

```text
teg:implementation/tegmentum/whisper-small@sha256:...
```

---

# 38. Componentized Models

A model MAY be exposed directly as a WebAssembly component.

Such a component SHOULD export:

```text
metadata
capabilities
semantic interfaces
```

For example:

```text
exports:
  cognition:transcribe
  cognition:model-metadata
```

Internally it might use:

```text
ORT
TVM
ExecuTorch
LiteRT
```

The caller does not need to know.

---

# 39. Engine Adapter Architecture

Each supported runtime SHALL implement the generic Cognition inference backend abstraction.

Conceptually:

```text
cognition-engine
    load(artifact)
    inspect()
    infer(inputs)
```

Implementations:

```text
cognition-ort
cognition-tvm
cognition-executorch
cognition-litert
```

Semantic interfaces SHALL NOT depend directly upon these modules.

The existing native lanes in cognition (`wasi-nn-native-host`
registering `host:{executorch,onnx,tvm,litert}-runtime`) are the
current realization of this pattern — those adapters SHALL grow
to serve as the engine substrate for the `cognition-runtime`
crate (§50).

---

# 40. Runtime Selection

An implementation MAY list multiple compatible engines.

Example:

```text
ONNX artifact
  → ORT
  → TVM import path
```

Resolver policy determines which engine is selected.

Applications MAY explicitly constrain runtime where required:

```text
engine: require(cognition:ort)
```

but SHOULD generally avoid doing so.

---

# 41. Execution Plan

After resolution, Cognition SHOULD construct an execution plan.

Example:

```text
Capability:
  teg:capability/cognition/transcribe

WIT contract:
  cognition:transcribe@1.0.0

Implementation:
  teg:implementation/tegmentum/whisper-small@sha256:...

Pipeline:
  decode audio      ← teg:preprocessor/cognition/audio-decode@sha256:...
  resample 16 kHz   ← teg:preprocessor/cognition/audio-resample@sha256:...
  log-Mel transform ← teg:preprocessor/cognition/log-mel@sha256:...
  model inference
  token decode      ← teg:postprocessor/openai/whisper-token-decode@sha256:...
  timestamp reconstruction

Engine:
  ORT

Artifacts:
  [...immutable TRI references...]

Device:
  WebGPU
```

Execution plans SHOULD be inspectable for debugging and observability.

---

# 42. Error Model

Cognition SHOULD expose semantic error classes.

Suggested top-level classes:

```text
invalid-input
unsupported-capability
resolution-failed
resource-not-found
resource-corrupt
signature-invalid
runtime-unavailable
runtime-failure
out-of-memory
unsupported-device
incompatible-model
pipeline-failure
```

Engine-specific errors MAY be attached as structured diagnostic information but SHOULD NOT become part of normal application control flow.

---

# 43. Security

Every downloaded immutable artifact SHALL be verified against its digest before execution.

Optional signatures SHOULD be supported independently of content addressing.

Digest proves:

> This is the expected content.

Signature proves:

> A particular party attested to this content.

These concepts SHALL remain distinct.

The existing `cognition-certification` crate implements the
signature side (Ed25519 CertificationRecords, KeyRing, policy).
The digest side lives in `cognition-manifest`. Both remain
first-class citizens of the spec (per §A amendment).

Future model trust policies may require:

```text
signed-by Tegmentum
signed-by model author
institutional attestation
approved license
tested-by Cognition
```

---

# 44. Model Verification Metadata

Cognition SHOULD support model validation status.

Example:

```text
verification:
    status: tested
    tested-by: teg:identity/tegmentum/...
    test-suite: teg:artifact/tegmentum/model-tests@sha256:...
```

This allows the model distribution system to preferentially host models known to execute correctly under supported Cognition runtimes.

---

# 45. Provenance

Model metadata SHOULD retain provenance.

Examples:

```text
source repository
upstream revision
conversion tool
conversion version
quantization procedure
compiler version
original digest
derived artifact digest
```

For derived artifacts:

```text
original model
      ↓
ONNX conversion
      ↓
quantization
      ↓
compiled TVM artifact
```

each transformation SHOULD be recoverable from provenance metadata.

---

# 46. Registry

A Tegmentum registry MAY provide:

```text
logical TRI → immutable TRI
```

and searchable metadata.

However, TRI SHALL NOT require the Tegmentum registry to function.

Private registries and offline resolution SHALL be valid use cases.

Resolution is federated by design.

Per §D amendment, a registry SHALL enforce version-immutability
at publish time; consumers that trust a registry to have done so
MAY use `@version` refs in lockfiles. Consumers requiring
zero-trust reproducibility MUST use `@digest` refs.

---

# 47. Namespace Ownership

Namespaces SHOULD support ownership.

Examples:

```text
openai
google
meta
tegmentum
organization-internal
```

Tegmentum SHOULD avoid asserting ownership of third-party models.

For example:

```text
teg:model/openai/whisper-small
```

describes upstream ownership or provenance.

A Tegmentum-specific executable transformation might instead be:

```text
teg:implementation/tegmentum/whisper-small-ort@sha256:...
```

**[Amended §B]** Note: the `-ort` suffix on the implementation
name is legal here because an implementation is engine-specific
by definition. Rule 4 (§67) forbids `-ort` in a *model* name, not
an implementation name.

---

# 48. Canonicalization

TRI textual forms MUST have a canonical representation to ensure:

* reliable signing
* deterministic comparison
* reproducible lockfiles
* stable cache keys

Canonicalization rules SHALL define:

* scheme casing (`teg:` MUST be lowercase);
* kind casing (lowercase, hyphen-separated);
* separator handling (`/` between kind/ns/name; `@` before revision);
* escaping (percent-encoding for reserved characters);
* digest algorithm casing (lowercase);
* digest encoding (lowercase hex; no separators inside the hex string).

The implementation SHOULD provide:

```text
parse()
canonicalize()
to-string()
equals()
```

`equals()` SHALL compare canonicalized forms only.

---

# 49. Suggested Rust Types

The Rust implementation might expose:

```rust
pub struct ResourceId {
    pub kind: ResourceKind,
    pub namespace: String,
    pub name: String,
    pub revision: Option<Revision>,
}

pub enum Revision {
    Version(String),
    Digest(Digest),
}

// Digest already lives in cognition-manifest — cognition-id
// re-exports it rather than defining a parallel type.
pub use cognition_manifest::Digest;
```

`ResourceId` SHOULD implement:

```text
FromStr
Display
Eq
Hash
Serialize
Deserialize
```

Canonical textual serialization MUST be used by `Display`.

---

# 50. Repository Structure

**[Amended §A]** Suggested Cognition repository layout, reflecting
the coalesce-with-existing decision — the xet-wasm cognition-*
crates are first-class spec citizens and grow to match the spec's
semantics:

```text
cognition/                       # this repo (the consumer)
├── wit/
│   ├── core/
│   ├── inference/
│   ├── transcribe/
│   ├── recognize/
│   ├── classify/
│   ├── detect/
│   ├── embed/
│   └── segment/
│
├── crates/
│   └── ...(existing cognition consumer crates)
│
└── docs/spec/
    └── cognition-tri.md         # this file

xet-wasm/                        # peer (identity + storage layer)
└── crates/
    ├── cognition-id/            ← NEW — TRI parser / canonicalizer / digest
    ├── cognition-model/         ← EXISTING — grows Model type per §14
    ├── cognition-manifest/      ← EXISTING — CBOR canonical manifest
    ├── cognition-resolver/      ← EXISTING — grows capability resolver per §29
    ├── cognition-store/         ← EXISTING — content-addressed cache
    ├── cognition-certification/ ← EXISTING — Ed25519 signing
    ├── cognition-xet/           ← EXISTING — Xet integration
    ├── cognition-xet-cas/       ← EXISTING — Xet CAS client
    ├── cognition-runtime/       ← NEW — engine adapter surface (§39)
    ├── cognition-pipeline/      ← NEW — pipeline runtime (§27, §41)
    └── cognition-model-component/ ← EXISTING — wasm-component wrapper
```

Engine adapter binaries live in cognition (where the native
lanes already exist):

```text
cognition/
└── crates/
    ├── wasi-nn-native-host/     ← EXISTING — hosts the engines
    ├── executorch-runtime-native/ ← EXISTING
    ├── (ort / tvm / litert adapters — existing)
    └── (semantic-capability consumer crates — new)
```

CLI tools (§51) SHOULD live in xet-wasm alongside the identity
crates, or in a new `cognition-cli` crate that depends on them.

---

# 51. CLI

A CLI SHOULD make the resource model visible.

Examples:

```text
cognition inspect teg:model/openai/whisper-small
```

```text
cognition resolve teg:model/openai/whisper-small
```

```text
cognition fetch teg:model/openai/whisper-small
```

```text
cognition resolve-capability teg:capability/cognition/transcribe
```

```text
cognition inspect-plan transcribe --model whisper-small
```

```text
cognition lock transcribe
```

Useful output SHOULD show both logical and immutable identifiers.

`cognition lock` defaults to digest-pinned output (§D amendment);
add `--allow-version-pins` to emit `@version` refs where the
resolving registry is trusted to enforce §7.2.

---

# 52. Short-Name Resolution

Convenience aliases SHOULD be supported.

Example:

```text
whisper-small
```

may resolve locally to:

```text
teg:model/openai/whisper-small
```

Short names SHALL NOT be considered canonical identifiers.

Ambiguous short names SHOULD produce an error rather than silently selecting arbitrary resources.

---

# 53. Integration with Hugging Face

Cognition SHOULD treat Hugging Face as one possible source provider.

Example user input:

```text
hf:openai/whisper-small
```

Resolver:

```text
HF reference
    ↓
HF repository/revision
    ↓
artifact discovery
    ↓
hash verification
    ↓
TRI manifest
```

Once resolved, execution SHOULD depend on immutable TRI resources rather than continued interpretation of Hugging Face repository layout.

The existing `HuggingfaceOrigin` in `cognition-resolver` already
implements this pattern; the `cognition-id::compat` module SHALL
expose `hf:ns/name` → `teg:model/ns/name` conversion.

---

# 54. Integration with WasmOS

WasmOS SHOULD provide:

* resource fetching;
* local content-addressed cache;
* peer discovery;
* distributed artifact retrieval;
* execution-engine availability;
* WebGPU/device access;
* persistent model storage;
* capability-aware scheduling.

Cognition supplies model semantics.

WasmOS supplies execution and distribution infrastructure.

Neither layer should duplicate the other.

---

# 55. Integration with Node-Based Pipeline UI

A visual pipeline editor can use Cognition capability metadata to determine valid connections.

For example:

```text
audio
  → transcribe
  → text
  → embed-text
  → embedding
```

Each component exposes typed WIT ports.

Invalid combinations can therefore be rejected structurally.

Because preprocessors and postprocessors are also full capability
components (§F amendment), the editor treats them uniformly with
models — every node is a capability component with typed input
and output ports. Type-compatible connections are allowed; anything
else is a structural error, not a runtime failure.

This is directly compatible with a future VelaFlow/xyFlow-based
pipeline editor.

---

# 56. Versioning

WIT semantic interfaces SHALL use normal package versioning.

Example:

```text
cognition:transcribe@1.0.0
```

TRI resource versions are distinct:

```text
teg:model/openai/whisper-small@v2
```

The two version systems MUST NOT be conflated.

**[Amended §C]** There is a THIRD identity that must also not be
conflated with the other two: the capability TRI (§16). The
capability TRI is a stable string alias (no version qualifier);
the WIT contract version is the semver contract shape; the
resource TRI version is the immutable content pin. A component
manifest declares all three coordinates explicitly (see §16
manifest example and §28 pipeline manifest).

Concretely:

- Capability TRI: `teg:capability/cognition/transcribe` — never
  changes across WIT revisions.
- WIT contract: `cognition:transcribe@1.0.0` — evolves under
  semver; `@^1` matches 1.x.x additive revisions; `@2.0.0` is a
  breaking bump.
- Resource TRI version: `teg:model/openai/whisper-small@v2` —
  MUST be immutable once published (§D amendment).

One versions the identity (never), one versions the API contract,
one versions a resource's content.

---

# 57. Compatibility Policy

A semantic interface should change rarely.

Model-specific features SHOULD normally appear as optional metadata or extensions rather than modifying the basic interface.

For example, Whisper-specific decoding controls should not automatically become required fields in the generic transcription interface.

Implementations MAY expose extension interfaces.

---

# 58. Extensions

Extensions SHOULD use separate namespaces.

Example:

```text
cognition:transcribe
openai:whisper-options
```

An application that imports the extension consciously accepts implementation coupling.

The standard capability remains portable.

---

# 59. Initial Implementation Phases

## Phase 1 — TRI Core

Implement:

* `cognition-id`  ← NEW crate in xet-wasm per §A amendment
* parser
* serializer
* canonicalization
* digest representation (re-exports `cognition-manifest::Digest`)
* tests
* alias representation
* `cognition-id::compat` module for `model://` and `hf:` alias
  conversion

Acceptance criteria:

* textual TRI round trips;
* invalid identifiers rejected;
* immutable IDs compare deterministically;
* canonical forms stable;
* legacy `model://ns/name@rev` refs parse via the compat module
  and round-trip through the TRI form.

---

## Phase 2 — Resource Metadata

Implement:

* model metadata (§14) — grows `cognition-model`
* artifact metadata — grows `cognition-manifest`
* implementation metadata (§15) — new type in `cognition-model`
* capability IDs (§16) — new curated registry, initially inline
* manifest format (§28) — grows `cognition-manifest`

Acceptance criteria:

* models and artifacts are independently identifiable;
* one model can reference multiple implementations;
* all implementation artifacts can be pinned by digest;
* capability TRI and WIT contract version are captured as
  independent fields in the manifest (§C amendment).

---

## Phase 3 — Generic Inference

Create common engine abstraction (`cognition-runtime`) and
adapters for:

* ORT
* TVM
* ExecuTorch
* LiteRT

These plumb into the existing native lanes
(`wasi-nn-native-host`, `executorch-runtime-native`, etc.).

Acceptance criteria:

* same generic inference invocation can execute equivalent models through different engines;
* model metadata remains engine independent.

---

## Phase 4 — First Semantic Interfaces

Implement:

* transcribe
* recognize-text
* embed
* classify
* detect

Select at least two materially different implementations for several interfaces to ensure the API is not accidentally model-specific.

Recommended validation:

```text
transcribe
    Whisper ORT
    Whisper alternate runtime

recognize-text
    Tesseract
    EasyOCR

embed
    multiple embedding models

detect
    multiple object detectors
```

---

## Phase 5 — Pipeline Manifest

Represent preprocessing, inference, and postprocessing explicitly.

Implement `cognition-pipeline`.

Preprocessor / postprocessor capability WIT packages (§F
amendment) — start with the ones needed by the Phase 4
implementations (image-decode, image-resize, image-normalize,
audio-decode, audio-resample, log-mel, token-decode, yolo-nms).

Acceptance criteria:

* pipeline graph can be inspected;
* each stage has identity;
* complete pipeline can be content addressed;
* pipeline can expose a semantic capability;
* type-incompatible stage connections are rejected at pipeline-
  validation time, not runtime.

---

## Phase 6 — Capability Resolver

Grow `cognition-resolver` to implement:

```text
resolve(capability, constraints)
```

Initial policies:

* runtime availability;
* device availability;
* cached artifact preference;
* memory limits;
* explicit model preference.

Constraints structured per §E amendment (hard `require` vs soft
`prefer`).

---

## Phase 7 — Lockfiles

Produce deterministic execution manifests containing only immutable references.

Acceptance criteria:

* resolved execution can be reproduced offline;
* no mutable references are consulted during locked execution;
* `cognition lock` defaults to digest-pinned output (§D amendment).

---

## Phase 8 — Distributed Resource Resolution

Integrate TRI resources with Cognition/WasmOS model distribution.

Potential providers:

* HTTP
* Hugging Face/Xet
* local cache
* WasmOS peer swarm
* enterprise mirrors

Artifact identity SHALL remain independent of provider.

---

# 60. Testing Strategy

## TRI Tests

Test:

* parsing
* normalization
* canonicalization
* invalid forms
* digest handling
* Unicode handling
* escaping
* version handling

Property tests SHOULD verify:

```text
parse(stringify(parse(x))) == parse(x)
```

for valid TRI values.

---

## 61. Engine Conformance Tests

Every Cognition engine adapter SHALL pass the same conformance suite.

Tests should include:

* scalar tensors;
* multidimensional tensors;
* dynamic shapes;
* multiple inputs;
* multiple outputs;
* invalid shape;
* invalid dtype;
* resource exhaustion;
* model load failure.

---

# 62. Capability Conformance Tests

Every implementation of a semantic interface SHALL pass interface-specific tests.

For transcription:

* sample rate conversion;
* empty audio;
* short audio;
* segmentation;
* timestamps;
* language metadata.

For detection:

* normalized coordinates (in original-image space per §H);
* no detections;
* multiple detections;
* confidence bounds;
* letterbox / aspect-ratio-preserving resize round-trip (source
  image at odd aspect ratio → detections back in original-image
  normalized space).

---

# 63. Golden Models

The project SHOULD maintain a small set of known-good models for engine and capability testing.

These models SHALL themselves be identified by immutable TRI values.

This prevents upstream repository changes from invalidating CI.

---

# 64. Observability

Cognition SHOULD expose structured execution diagnostics.

Useful fields include:

```text
logical capability
selected model
resolved implementation
engine
device
cache hit/miss
artifact fetch source
model load duration
preprocessing duration
inference duration
postprocessing duration
total duration
```

Diagnostics SHOULD use TRI identifiers so executions can be correlated precisely.

---

# 65. Performance

Semantic abstraction MUST NOT imply poor performance.

Implementations SHOULD minimize:

* tensor copies;
* serialization boundaries;
* memory allocation;
* model reloads;
* host/guest transitions.

**[Amended §G]** The `TAG_LIST_U8_VIEW` / `TAG_LIST_F32_VIEW` /
`TAG_LIST_S64_VIEW` fast-path codecs already ship in the JS-side
`web/src/runtime/codec.js` and Rust-side
`wasmcm_runtime_guest::codec`; both are byte-identical, zero-copy
transport shortcuts for homogeneous `list<u8>` / `list<f32>` /
`list<s64>` values. New codec paths SHALL preserve this
optimization (banning it would regress the fs-read hot path from
~30 ms to ~38.7 s at 2112×40 KB frames — measured).

Future WIT interfaces SHOULD investigate:

* resource-backed tensors;
* shared memory;
* zero-copy buffers;
* GPU resource handles.

The semantic API should remain stable while lower layers optimize data movement.

---

# 66. Non-Goals

The initial implementation does not need to:

* define every possible ML capability;
* replace Hugging Face as a discovery ecosystem;
* provide a universal model conversion format;
* hide every engine-specific feature;
* guarantee interchangeable numerical results between implementations;
* dynamically optimize models;
* create a centralized mandatory Tegmentum registry.

The immediate goal is a clean architectural boundary.

---

# 67. Architectural Rules

The following rules should be treated as normative.

### Rule 1

Applications SHOULD request semantic capabilities rather than inference engines.

### Rule 2

Every immutable artifact SHALL have a digest.

### Rule 3

A human-readable resource name is a reference, not an identity.

### Rule 4

**[Amended §B]** Runtime, precision, target device, and
serialization format SHALL NOT be encoded into conceptual **model**
identity. Implementation identity MAY carry engine / precision /
target in its name; those are structural attributes of what an
implementation *is*, not incidental packaging.

### Rule 5

Preprocessing and postprocessing SHALL be modeled explicitly, as
capability components with typed WIT surfaces (§F amendment).

### Rule 6

Every semantic implementation SHALL ultimately resolve to immutable resources before execution.

### Rule 7

Inference engines SHALL remain replaceable implementation details.

### Rule 8

External ecosystem identifiers MAY be accepted as aliases but SHALL NOT define Cognition's internal identity model.

### Rule 9

Resolved execution SHOULD be reproducible without access to a central registry.

### Rule 10

The generic tensor inference interface SHALL remain available as an escape hatch.

### Rule 11 (new)

**[Amended §C]** Capability identity (stable TRI alias), WIT
contract version (semver), and resource content version
(immutable pin) are three independent coordinate systems and
SHALL NOT be conflated. A manifest that declares a capability
implementation carries all three.

### Rule 12 (new)

**[Amended §D]** A `@version`-qualified TRI is a spec-level
immutability commitment. Registries SHALL enforce it at publish
time; a registry that permits `@version` re-publish is in
violation.

---

# 68. Example: Whisper

Application:

```text
transcribe(audio)
```

Resolver:

```text
capability:
    teg:capability/cognition/transcribe

wit-contract:
    cognition:transcribe@1.0.0

selected implementation:
    teg:implementation/tegmentum/whisper-small@sha256:I1

model:
    teg:model/openai/whisper-small@sha256:M1

tokenizer:
    teg:tokenizer/openai/whisper@sha256:T1

runtime:
    cognition:ort

pipeline stages:
    teg:preprocessor/cognition/audio-decode@sha256:P1
    teg:preprocessor/cognition/audio-resample@sha256:P2
    teg:preprocessor/cognition/log-mel@sha256:P3
    (inference)
    teg:postprocessor/openai/whisper-token-decode@sha256:P4

artifact:
    teg:artifact/tegmentum/whisper-small-onnx@sha256:A1
```

The application never needs to know the ONNX tensor names.

---

# 69. Example: OCR

Application:

```text
recognize-text(image)
```

Machine A resolves:

```text
Tesseract component
```

Machine B resolves:

```text
EasyOCR / ORT
```

Both return:

```text
recognized-text
```

The application's contract remains unchanged.

---

# 70. Example: Explicit Model Selection

Applications are not prohibited from selecting a model.

For research or reproducibility:

```text
resolve(
    capability = teg:capability/cognition/transcribe,
    constraints = {
        model: require(teg:model/openai/whisper-small@sha256:...),
    }
)
```

The semantic interface still remains:

```text
transcribe(audio)
```

This keeps model selection separate from API selection.

---

# 71. Expected Result

After implementation, Cognition should allow a developer to think:

```text
I need transcription.
```

rather than:

```text
I need Whisper Small converted to ONNX with this tokenizer,
these tensor names, these preprocessing steps, this runtime,
this WebGPU provider, this postprocessing code, and this cache path.
```

The complexity still exists.

Cognition owns it.

The model runtime ecosystem becomes infrastructure rather than application architecture.

At the identity level, the developer should be able to distinguish clearly between:

```text
"What model do I mean?"
```

and:

```text
"What exact immutable bytes am I executing?"
```

TRI provides that distinction.

The resulting architecture is therefore:

```text
Semantic capability
        ↓
Cognition resolution
        ↓
Logical model
        ↓
Concrete implementation
        ↓
Immutable TRI resources
        ↓
Preprocess → infer → postprocess
        ↓
ORT / TVM / ExecuTorch / LiteRT
        ↓
WasmOS execution and distribution
```

That should be the core architectural direction for the next Cognition implementation phase.
