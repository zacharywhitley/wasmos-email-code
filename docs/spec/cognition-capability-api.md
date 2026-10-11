# Cognition Top-Level Model API

**Status:** Proposed
**Filed:** 2026-09-18
**Scope:** Cognition public API, model registry, runtime abstraction, model import/adaptation, composition
**Primary principle:** Applications invoke *capabilities*, not model architectures or inference runtimes.

**Design rule (must live near the top of every derived doc):**

> A Cognition API operation represents a fundamental semantic
> transformation, not a model family, model architecture, framework,
> runtime, provider, or externally defined task name.

Hugging Face's own definition of a "task" describes the *shape* of a
model's API — its inputs and outputs.  The Hub exposes 50+ task
labels across multimodal, NLP, vision, audio, tabular, and RL,
despite hosting over 3 million models.  Cognition should treat the
HF task taxonomy as an **import/discovery vocabulary** and expose a
smaller algebra of capabilities one abstraction level below.

**Companion specs** (this doc lives on top of all of them):

- [`cognition-tri.md`](./cognition-tri.md) — identity, resolver,
  lockfile, distribution, engines.  Provides the ResourceId +
  capability TRI + WIT-contract-version + resource-revision
  coord system this doc's `CapabilityDescriptor` and
  `ModelDescriptor` bind to.
- [`cognition-semantic-model-framework.md`](./cognition-semantic-model-framework.md)
  — model packaging, CMP archive, HF importer, generation
  framework.  This doc's ModelCatalog + Adapter machinery is what
  a semantic-model-framework CMP flows through.
- [`cognition-component-pipeline-framework.md`](./cognition-component-pipeline-framework.md)
  — generic typed component pipeline, EdgeMode/EdgeConfig, xyflow
  emit.  This doc's `pipeline()` builder emits Component Pipeline
  Framework plans.

---

## 1. Goals

Cognition SHALL provide a stable API over heterogeneous
machine-learning models and execution engines.

An application must be able to express:

```text
classify this
embed this
detect things in this
segment this
generate this
transform this
rank these
extract structure from this
```

without knowing whether execution ultimately uses ONNX Runtime,
ExecuTorch, LiteRT, TVM, llama.cpp, WebGPU, CoreML, a native
implementation, or some future runtime.

Consequently:

```text
Application
    │
    ▼
Cognition Capability API
    │
    ▼
Model Resolver
    │
    ▼
Model Adapter
    │
    ▼
Execution Provider
    │
    ├── ONNX Runtime
    ├── ExecuTorch
    ├── LiteRT
    ├── TVM
    ├── llama.cpp
    ├── WebGPU
    └── ...
```

Runtime APIs MUST NOT leak through the Cognition public capability
API.

---

## 2. Core abstraction

A model is conceptually a typed transformation:

```
M : I -> O
```

where `I` and `O` have both a physical representation and a
semantic meaning.

Examples:

```text
Image<Rgb8>          -> Classification<Label>
Image<Rgb8>          -> Detection<BoundingBox, Label>
Image<Rgb8>          -> Segmentation<Mask, Label>
Text                 -> Embedding<F32, 768>
Audio                -> Transcript
Text                 -> Text
Volume               -> SegmentationVolume
```

Cognition MUST NOT treat `Tensor<f32>` as a sufficient public
description of a model interface.  The tensor is an *execution*
representation.  The semantic type is the *API*.

---

## 3. Three-level taxonomy

Cognition distinguishes three concepts systems like Hugging Face
tend to conflate.

### 3.1 Operation

Describes *what* computation occurs.  Initial vocabulary:

```text
CLASSIFY   EMBED     DETECT     SEGMENT   ESTIMATE
GENERATE   TRANSFORM RANK       RETRIEVE  EXTRACT   TRACK
```

This list is deliberately difficult to expand.  A new Hugging Face
task does **not** justify a new Cognition operation.

### 3.2 Modality

Describes the semantic medium being consumed or produced:

```text
TEXT   IMAGE   VIDEO   AUDIO   DOCUMENT   TABLE
TENSOR VOLUME  POINT_CLOUD     STRUCTURED
```

Domain-specific modalities MAY be registered without changing the
core API (e.g. Tegmentum Health may eventually register
`DICOM_IMAGE`, `DICOM_VOLUME`, `FHIR_RESOURCE`, `ECG`, `WAVEFORM`).

### 3.3 Capability

```
Capability = Operation + InputTypes + OutputTypes + Semantics
```

Examples:

```text
CLASSIFY(Image) -> Classification
CLASSIFY(Audio) -> Classification
CLASSIFY(Text)  -> Classification
CLASSIFY(Table) -> Classification

GENERATE(Text)        -> Text
GENERATE(Text)        -> Image
GENERATE(Image, Text) -> Image
GENERATE(Text)        -> Audio
GENERATE(Text)        -> Video
```

One operation × many modality combinations, not a separate API per
combination.

---

## 4. Core semantic types

### Inputs

```rust
enum Value {
    Text(Text),
    Image(Image),
    Audio(Audio),
    Video(Video),
    Document(Document),
    Table(Table),
    Volume(Volume),
    Tensor(Tensor),
    Structured(StructuredValue),
}
```

Semantic handles, not necessarily owning buffers:

```rust
struct Image {
    data: Buffer,
    format: PixelFormat,
    width: u32,
    height: u32,
    channels: u16,
    color_space: ColorSpace,
}
```

The same underlying memory could be CPU, GPU, shared Wasm, or
memory-mapped storage — see §23 (zero-copy).

---

## 5. Classification

```rust
struct Classification {
    predictions: Vec<ClassPrediction>,
}

struct ClassPrediction {
    label: Label,
    score: f32,
}
```

Applies to image, audio, video, text, tabular, zero-shot, and
zero-shot image classification.  The zero-shot distinction belongs
in *request configuration*, not the result type.

---

## 6. Detection

```rust
struct Detection {
    objects: Vec<DetectedObject>,
}

struct DetectedObject {
    label: Label,
    score: f32,
    region: Region,
}

enum Region {
    Box2D(Box2D),
    Box3D(Box3D),
    Polygon(Polygon),
    Keypoints(Vec<Keypoint>),
    TimeRange(TimeRange),
    Span(TextSpan),
}
```

Deliberately broader than computer vision:

```text
Text  -> Detection<TextSpan>       (NER)
Image -> Detection<Box2D>          (object detection)
Image -> Detection<Keypoints>      (keypoint detection)
Audio -> Detection<TimeRange>      (event detection)
```

---

## 7. Segmentation

Segmentation gets its own operation because output characteristics
and storage requirements differ enough from ordinary detection.

```rust
struct Segmentation {
    segments: Vec<Segment>,
}

struct Segment {
    label: Option<Label>,
    score: Option<f32>,
    mask: Mask,
}
```

Masks SHOULD support bitmap, RLE, polygon, sparse, and tensor
representations, in 2D, 3D-voxel, and temporal flavors:

```text
Image  -> Segmentation2D
Volume -> Segmentation3D
Video  -> TemporalSegmentation
```

All three are manifestations of the same operation.

### 7.1 Panoptic segmentation

Instance segmentation (this and this and this — countable
things) and semantic segmentation (this region is sky, that
region is road — uncountable stuff) both fit the same
`Segmentation { segments: Vec<Segment> }` shape.  Panoptic
segmentation is their union: a per-image labelling where every
pixel belongs to exactly one segment, and each segment carries
a "thing" vs. "stuff" tag.

`Segment.is_thing: Option<bool>` carries this distinction —
`Some(true)` for a countable instance (person, car, dog),
`Some(false)` for a stuff region (sky, road, grass), `None`
when the backend doesn't publish the distinction (every
semantic-seg + prompt-driven backend today falls here).
Additive extension; callers that ignore the field see no
behavior change.

Adapters route panoptic backends' per-segment thing/stuff flag
through `BackendSegment.is_thing` on the segmenter's backend
trait; the adapter passes it verbatim onto the emitted
`Segment.is_thing`.  A caller consuming a Panoptic-FCN or
Mask2Former-Panoptic export gets a full panoptic set as a flat
`Vec<Segment>` where instances and regions coexist.

### 7.2 In-tree implementers

| Adapter crate | Backend family | Notes |
|---|---|---|
| `cognition-capability-adapter-segment-composed` | SegFormer / DeepLabV3+ / Mask2Former | Semantic-seg default; SegmentBackend trait routes through the composed guest (`crates/segment-component/`) + `inference-provider-ort`.  Emits bitmap / COCO-uncompressed-RLE / polygon (Moore-neighbor outer + hole tracing) / tensor. |
| `cognition-capability-adapter-segment-composed` (SAM-2 branch) | SAM-2 (Segment-Anything V2) | Prompt-driven (point / box / grid); two-graph inference via `crates/segment-sam2-component/`. |
| `cognition-capability-adapter-segment-from-detect` | *(placeholder, retired)* | Rectangular polygon per detected box.  `#[deprecated]` — migrate to `ComposedSegmentAdapter`. |

The composed guest imports `tegmentum:ai/inference`; the FULL
composed artifact imports `host:onnx-runtime` at the boundary
(`world segmenter-composed` / `world sam2-segmenter-composed`
in `wit/world.wit`).  Runner: `segment-component-wasmos-linked`.

---

## 8. Estimation

Continuous or structured numerical inference:

```rust
struct Estimate {
    value: EstimateValue,
    confidence: Option<Confidence>,
}

enum EstimateValue {
    Scalar(f64),
    Vector(Tensor),
    Field(Tensor),
    Structured(StructuredValue),
}
```

Covers depth estimation, optical flow, pose estimation, normal
estimation, tabular regression, age estimation, quality estimation,
risk prediction.  HF `depth-estimation` becomes:

```text
ESTIMATE(Image) -> Field<Depth>
```

rather than a fundamental Cognition API.

### 8.1 In-tree implementers

Three sub-interfaces of `tegmentum:ai/estimate` (see
`wit/estimate.wit`), each with its own adapter + composed guest:

| Adapter crate | Backend family | WIT world | Notes |
|---|---|---|---|
| `cognition-capability-adapter-estimate-depth` | Depth-Anything V2 / DPT / MiDaS | `depth-estimate-composed` | Guest at `crates/depth-estimate-component/`; runner `depth-component-wasmos-linked`.  ImageNet normalise + patch-14-multiple size (default 518); optional per-image affine [0, 1] alignment for scale-free outputs. |
| `cognition-capability-adapter-estimate-flow` | RAFT / GMFlow / PWC-Net | `flow-estimate-composed` | Guest at `crates/flow-estimate-component/`; runner `flow-component-wasmos-linked`.  Two-frame input; enforces matching source dims via `dimension-mismatch`; RAFT-style [0, 1]-only normalisation. |
| `cognition-capability-adapter-estimate-regression` | Scalar heads (NIMA / DEX age / …) | `regression-estimate-composed` | Guest at `crates/regression-estimate-component/`; runner (aspirational, uses `depth-component-wasmos-linked` shape).  Optional `low` / `high` output tensors turn into a `quantile-interval` on the return. |
| `cognition-capability-adapter-estimate-count` | *(placeholder, retired)* | — | Count-of-detected-objects.  `#[deprecated]` — migrate to depth/flow/regression per the estimate shape needed. |

---

## 9. Embedding

First-class because it is both extremely common and highly
compositional.

```rust
struct Embedding {
    vector: Tensor,
    space: EmbeddingSpace,
}

struct EmbeddingSpace {
    model: ModelId,
    revision: ModelRevision,
    dimension: u32,
    normalization: Normalization,
}
```

Two 768-dimensional vectors are **not necessarily comparable**.
Cognition MUST prevent accidental comparison of incompatible
embedding spaces unless explicitly overridden.

`Text -> Embedding`, `Image -> Embedding`, `Audio -> Embedding`,
`Video -> Embedding` all use the same operation.  HF
`feature-extraction`, `image-feature-extraction`,
`sentence-similarity`, and `visual-document-retrieval` naturally
map here.

---

## 10. Ranking and retrieval

Separate operations because retrieval includes candidate discovery
whereas ranking assumes candidates are already known.

```rust
fn rank(query: Value, candidates: &[Value], options: RankOptions) -> RankedResults;
fn retrieve(query: Value, corpus: Corpus, options: RetrieveOptions) -> RetrievalResults;
```

Internally either can use embeddings, cross-encoders, lexical
search, learned sparse representations, or hybrid methods.
Applications SHOULD NOT have to care.

---

## 11. Extraction

Converts unstructured or semi-structured content into structured
information:

```rust
fn extract(input: Value, schema: Schema, options: ExtractOptions) -> StructuredValue;
```

Covers named entities, document fields, OCR structure, question
answering, table extraction, clinical concepts, relationships.
Question answering is a specialized extraction request:

```text
EXTRACT(document, schema = Answer(question))
```

not a separate architecture.

---

## 12. Generation

Strongly multimodal:

```rust
fn generate(context: Context, target: OutputType, options: GenerateOptions) -> Stream<Value>;

struct Context {
    inputs: Vec<NamedValue>,
}
```

Absorbs the entire HF multimodal Cartesian product:

```text
Text                 -> Text
Text                 -> Image
Text                 -> Video
Text                 -> Audio

Image + Text         -> Text
Image + Text         -> Image
Image + Text         -> Video

Audio + Text         -> Text
```

Cognition does **not** need an API for every Cartesian product.
That's exactly the explosion this doc is trying to avoid.

---

## 13. Transform

Transforms a value while retaining approximately the same semantic
modality:

```rust
fn transform(input: Value, instruction: Option<Value>, options: TransformOptions) -> Value;
```

Covers denoising, super-resolution, style transfer, inpainting,
audio enhancement, source separation, translation, summarization.

**GENERATE** creates a new artifact from a conditioning context;
**TRANSFORM** preserves the identity or informational relationship
of an existing artifact.  The distinction is occasionally fuzzy.
Acceptable.

---

## 14. Tracking

First-class because it introduces persistent state:

```rust
trait Tracker {
    fn push(&mut self, frame: Value) -> TrackResult;
    fn reset(&mut self);
}

struct Track {
    id: TrackId,
    label: Option<Label>,
    confidence: f32,
    region: Region,
    state: TrackState,
}
```

Conceptually `Track = Detect(X_t) + Identity + TemporalState`.  Not
intrinsically visual — could operate over objects, speakers,
entities, signals, events.

### 14.1 In-tree implementers

| Adapter crate | Backend family | Notes |
|---|---|---|
| `cognition-capability-adapter-track-bytetrack` | ByteTrack over any detect Cognition | Default detect-driven tracker.  Uses `cognition-tracking-runtime`'s Kalman (SORT-family 8-state) + Kuhn-Munkres Hungarian + two-pass IoU association.  Emits `DetectedObject.id: Some("<stable u64>")`.  Composed guest at `crates/track-bytetrack-component/`. |
| `cognition-capability-adapter-track-sam2-video` | SAM-2 mask-driven video tracking | Composes over a segmenter (routes to `segment-sam2-component` at plan-time).  Grid-prompt masks per frame → tight axis-aligned bbox per mask → ByteTrack association.  Composed guest at `crates/track-sam2-video-component/`. |
| `cognition-capability-adapter-track-per-frame` | *(placeholder, retired)* | Stateless per-frame detect; no identity carry.  `#[deprecated]` — migrate to `ByteTrackAdapter` (or `Sam2VideoTrackAdapter`). |

Both composed track guests export the resource-based
`tegmentum:ai/track-session` interface (see
`wit/track-session.wit`) — session methods `push(frame, options)`,
`reset()`, plus `save-state()` / `restore-state()` for cross-
process crash recovery + the reserved SAM-2 memory-attention
carrier (variant tag `VARIANT_SAM2_MEMORY = 1` in
`cognition-tracking-runtime::snapshot`).

Bench harness: `scripts/bench-track.sh` scores MOTA on MOT16
sequences via two modes — `MODE=det-txt` (the MOT-challenge
protocol; consumes MOT16's provided `det.txt` through
`cognition-tracking-runtime/examples/mot16_run.rs`) or
`MODE=e2e` (composed detect + ByteTrack via
`detect-component-wasmos-linked/examples/mot16_e2e.rs`).

---

## 15. Hugging Face mapping

HF's task classification is coarse-grained.  Cognition imports
`pipeline_tag` metadata but normalizes it into the capability
algebra above.

| Hugging Face task | Cognition |
|---|---|
| Image Classification | `CLASSIFY(Image)` |
| Video Classification | `CLASSIFY(Video)` |
| Audio Classification | `CLASSIFY(Audio)` |
| Text Classification | `CLASSIFY(Text)` |
| Tabular Classification | `CLASSIFY(Table)` |
| Zero-Shot Classification | `CLASSIFY(Text, labels)` |
| Zero-Shot Image Classification | `CLASSIFY(Image, labels)` |
| Object Detection | `DETECT(Image)` |
| Zero-Shot Object Detection | `DETECT(Image, labels)` |
| Keypoint Detection | `DETECT(Image) -> Keypoints` |
| Image Segmentation | `SEGMENT(Image)` |
| Mask Generation | `SEGMENT(Image)` |
| Depth Estimation | `ESTIMATE(Image) -> DepthField` |
| Tabular Regression | `ESTIMATE(Table)` |
| Feature Extraction | `EMBED(*)` |
| Image Feature Extraction | `EMBED(Image)` |
| Sentence Similarity | `EMBED + SIMILARITY` |
| Text Ranking | `RANK(Text, Text[])` |
| Visual Document Retrieval | `RETRIEVE(Document)` |
| Token Classification | `DETECT(Text) -> TextSpan` |
| Question Answering | `EXTRACT(Context, AnswerSchema)` |
| Document QA | `EXTRACT(Document, AnswerSchema)` |
| Table QA | `EXTRACT(Table, AnswerSchema)` |
| Text Generation | `GENERATE(Context) -> Text` |
| Text-to-Image | `GENERATE(Context) -> Image` |
| Text-to-Video | `GENERATE(Context) -> Video` |
| Text-to-Speech | `GENERATE(Context) -> Audio` |
| Image-to-Text | `GENERATE(Image) -> Text` |
| Image-Text-to-Text | `GENERATE(Image + Text) -> Text` |
| Image-to-Video | `GENERATE(Image) -> Video` |
| Image-to-3D | `GENERATE(Image) -> Volume/Mesh` |
| Text-to-3D | `GENERATE(Text) -> Volume/Mesh` |
| Image-to-Image | `TRANSFORM(Image)` |
| Video-to-Video | `TRANSFORM(Video)` |
| Audio-to-Audio | `TRANSFORM(Audio)` |
| Translation | `TRANSFORM(Text)` |
| Summarization | `TRANSFORM(Text)` |
| Automatic Speech Recognition | `TRANSFORM(Audio) -> Text` |
| Fill-Mask | `GENERATE / ESTIMATE(TextSpan)` |

**The mapping is data, not API code.**  When Hugging Face invents
another task next year, Cognition does not gain a new public API
unless the task exposes a genuinely novel computational primitive.

---

## 16. Model descriptor

Every registered model has a normalized descriptor:

```rust
struct ModelDescriptor {
    id: ModelId,
    revision: ModelRevision,

    capabilities: Vec<CapabilityDescriptor>,
    artifacts: Vec<ModelArtifact>,
    metadata: ModelMetadata,

    requirements: Requirements,
    provenance: Provenance,
}

struct CapabilityDescriptor {
    operation: Operation,
    inputs: Vec<InputDescriptor>,
    outputs: Vec<OutputDescriptor>,
    parameters: ParameterSchema,
    semantics: SemanticMetadata,
}
```

Example:

```yaml
model:
  id: "facebook/detr-resnet-50"

capabilities:
  - operation: detect
    inputs:
      - modality: image
        formats: [rgb8]
    outputs:
      - type: detection
        region: box2d
    semantics:
      labels: coco
```

---

## 17. Artifact is separate from model

Hard architectural law.  A logical model can have multiple
executable artifacts:

```text
Model
 ├── model.onnx
 ├── model.gguf
 ├── model.tflite
 ├── model.pte
 ├── model.mlpackage
 └── model.wasm
```

Represented as:

```rust
struct ModelArtifact {
    format: ArtifactFormat,
    location: ArtifactLocation,
    precision: Precision,
    quantization: Option<Quantization>,
    requirements: Requirements,
    checksum: Digest,
}
```

The model is the semantic object.  The artifact is one executable
representation.

---

## 18. Execution providers

```rust
trait ExecutionProvider {
    fn supports(&self, artifact: &ModelArtifact, device: &Device) -> Support;
    fn compile(&self, artifact: &ModelArtifact, options: CompileOptions) -> Executable;
    fn execute(&self, executable: &Executable, inputs: &[Tensor]) -> Vec<Tensor>;
}
```

`OnnxProvider`, `ExecuTorchProvider`, `LiteRTProvider`,
`TVMProvider`, `LlamaCppProvider`, `WebGPUProvider`,
`CoreMLProvider`, `WasmProvider`.

Providers know **nothing about application semantics**.  They
execute tensor programs.

---

## 19. Model adapters

The layer between semantic Cognition operations and tensor
execution:

```text
Semantic Value
      │
      ▼
 preprocessing
      │
      ▼
Tensor[]
      │
      ▼
ExecutionProvider
      │
      ▼
Tensor[]
      │
      ▼
 postprocessing
      │
      ▼
Semantic Result
```

An adapter owns tokenization, resizing, normalization, tensor
layout, label maps, thresholds, NMS, mask decoding, sampling,
generation loops, and output decoding.

Essential.  Otherwise all the ugly model-specific behavior leaks
into Cognition's supposedly clean API.

---

## 20. Model resolution

Specific:

```rust
cognition.model("some/model").classify(image)
```

Capability-driven:

```rust
cognition.classify(image)
```

with constraints:

```rust
cognition.classify(image)
    .require(Device::Local)
    .prefer(Acceleration::Gpu)
    .max_memory(2.gb())
    .max_latency(20.ms())
    .execute()
```

The resolver then chooses:

```text
Capability -> Candidate Models -> Compatible Artifacts
           -> Available Providers -> Available Devices
           -> Policy -> ExecutionPlan
```

This is where Cognition becomes considerably more interesting than
simply wrapping ONNX Runtime.

---

## 21. Capability queries

Registry must be inspectable:

```rust
cognition.models().supporting(
    Capability::detect().input(Modality::Image)
)

cognition.resolve(
    Capability::embed()
        .input(Modality::Text)
        .output_dimension(384)
)
```

CLI equivalent:

```text
cognition models list
cognition models list --operation detect --input image
cognition models inspect facebook/detr-resnet-50
cognition capabilities
cognition providers
```

Hugging Face becomes one discovery source:

```text
cognition models search huggingface --task object-detection
```

with Cognition translating:

```text
HF object-detection  ->  DETECT(Image) -> Detection<Box2D>
```

---

## 22. Composition

Because inputs and outputs are typed, pipelines become type-checked
compositions:

```rust
let pipeline =
    cognition.pipeline()
        .detect(person_detector)
        .crop()
        .embed(person_embedder)
        .retrieve(person_database);
```

The pipeline compiler rejects `Audio -> ImageSegmenter` before
inference begins.

---

## 23. Zero-copy execution

Semantic values SHOULD be buffer views rather than serialized
blobs:

```text
Camera -> GPU Image -> Detector -> GPU Tensor -> Segmenter
```

must not become:

```text
GPU -> copy -> CPU -> encode PNG -> memory -> decode PNG
    -> CPU tensor -> copy -> GPU
```

The execution planner understands memory domain, device, layout,
dtype, shape, ownership, and lifetime, and optimizes transitions.
Particularly important for Krueger and medical imaging where a
"value" could be a multi-gigabyte volume.

---

## 24. Streaming

Streaming MUST be part of the API from the beginning, not
retrofitted for LLMs.

```rust
trait Invocation {
    type Output;
    fn execute() -> Result<Self::Output>;
    fn stream() -> Stream<Result<OutputEvent>>;
}

enum OutputEvent {
    Partial(Value),
    Delta(ValueDelta),
    Progress(Progress),
    Complete(Value),
}
```

Handles LLM tokens, speech recognition, speech synthesis, video
generation, tracking, progressive segmentation, and long-running
inference without a special "LLM streaming API."

---

## 25. Sessions and state

Models are normally stateless.  Persistent inference state gets an
explicit `Session`:

```rust
let session = cognition.session(model);
session.invoke(...);
session.invoke(...);
```

Sessions carry KV cache, tracking state, conversation context,
stream state, recurrent hidden state, provider resources, GPU
allocations.

---

## 26. Generic invocation escape hatch

Cognition will encounter models that don't fit the standard
algebra.  Do not distort the API to accommodate every research
model.  Provide:

```rust
cognition.invoke(model, NamedInputs, InvocationOptions) -> NamedOutputs
```

where inputs/outputs are typed tensors or semantic values.

```text
90-95% models:  ergonomic capability API
weird models:   generic typed invocation
```

A strange HF model doesn't force a permanent Cognition abstraction.

---

## 27. Proposed public API

```rust
trait Cognition {
    fn classify(...);
    fn embed(...);
    fn detect(...);
    fn segment(...);
    fn estimate(...);

    fn generate(...);
    fn transform(...);

    fn extract(...);
    fn rank(...);
    fn retrieve(...);

    fn track(...);

    fn invoke(...);

    fn model(...);
    fn resolve(...);
    fn pipeline(...);
    fn session(...);
}
```

Roughly the entire conceptual API.  Everything else belongs
underneath it.

---

## 28. WIT boundary

Given WasmOS, the semantic API is expressible through WIT:

```wit
interface cognition {
    classify:  func(request: classify-request)  -> result<classification, cognition-error>;
    embed:     func(request: embed-request)     -> result<embedding, cognition-error>;
    detect:    func(request: detect-request)    -> result<detection, cognition-error>;
    segment:   func(request: segment-request)   -> result<segmentation, cognition-error>;
    estimate:  func(request: estimate-request)  -> result<estimate, cognition-error>;
    generate:  func(request: generate-request)  -> result<generation, cognition-error>;
    transform: func(request: transform-request) -> result<value, cognition-error>;
    invoke:    func(request: invocation)        -> result<outputs, cognition-error>;
}
```

Streaming uses WasmOS resources/streams rather than forcing the
entire generated artifact across a call boundary.

---

## 29. Hugging Face integration

Hugging Face is a **catalog provider**, not built into Cognition's
ontology.

```rust
trait ModelCatalog {
    fn search(&self, query: ModelQuery) -> Vec<CatalogModel>;
    fn describe(&self, id: ExternalModelId) -> CatalogModel;
    fn acquire(&self, artifact: ArtifactReference) -> ModelArtifact;
}
```

`HuggingFaceCatalog`, `LocalCatalog`, `OCIModelCatalog`,
`TegmentumCatalog`, `FilesystemCatalog` coexist.

During HF import:

```text
HF repository -> HuggingFaceAdapter -> Cognition ModelDescriptor
```

using `pipeline_tag`, `config.json`, model card, artifacts,
metadata.

HF's `pipeline_tag` is evidence for capability resolution, not
unquestioned truth.  Imported descriptors record:

```text
declared capability
inferred capability
verified capability
```

separately.

---

## 30. Resulting architecture

```text
                       APPLICATIONS
                            │
                            ▼
              ┌─────────────────────────┐
              │ Cognition Capability API│
              │                         │
              │ classify   generate     │
              │ embed      transform    │
              │ detect     extract      │
              │ segment    rank         │
              │ estimate   retrieve     │
              │ track      invoke       │
              └────────────┬────────────┘
                           │
                    typed semantics
                           │
                           ▼
                ┌───────────────────┐
                │ Capability Resolver│
                └─────────┬─────────┘
                          │
             ┌────────────┴────────────┐
             ▼                         ▼
       Model Registry             Model Catalogs
                                      │
                          ┌───────────┼───────────┐
                          ▼           ▼           ▼
                         HF         Local        OCI
             │
             ▼
       Model Adapter
             │
      semantic <-> tensor
             │
             ▼
       Execution Planner
             │
      ┌──────┼──────┬────────┬────────┐
      ▼      ▼      ▼        ▼        ▼
     ORT    TVM   LiteRT   ExecuTorch llama.cpp ...
      │
      └──────┬──────┴────────┴────────┘
             ▼
         WasmOS / Host
             │
      ┌──────┼────────┐
      ▼      ▼        ▼
     CPU    GPU      NPU
```

The horizontal line between semantic inference and execution is the
key architectural rule.

Above:  "Detect pulmonary nodules in this CT."
Below:  "Take these buffers with these shapes, execute this graph
         on this device, and return these buffers."

Neither side knows more about the other than necessary.

---

## 31. Implementation sequence

**Phase 1 — Type system and descriptors.**  Implement `Value`,
modality types, `Operation`, `CapabilityDescriptor`,
`ModelDescriptor`, `ModelArtifact`, semantic result types, and
generic `invoke()`.  No clever model selection yet.

**Phase 2 — Core capabilities.**  Implement `classify`, `embed`,
`detect`, `segment`, `estimate`, `generate`, and `transform`.  Have
each resolve to adapters sitting on top of Cognition's existing
execution engines.

**Phase 3 — Hugging Face catalog.**  Import `pipeline_tag`, model
metadata, artifact metadata, labels/configuration and model cards;
map HF tasks into Cognition capabilities.  Do not introduce HF
terminology into the core API.

**Phase 4 — Resolver/planner.**  Introduce capability-based
selection across model → artifact → provider → device, including
quantization, hardware requirements, memory, latency policy and
zero-copy planning.

**Phase 5 — Composition.**  Add pipelines, streaming, sessions,
`extract`, `rank`, `retrieve`, and `track`.  Once semantic typing
exists, pipeline composition becomes much easier.

---

## 32. Anchor

```
Model =
    Capability
    + Artifact
    + Adapter
```

```
Execution =
    Model
    + Provider
    + Device
    + Policy
```

That separation is what Cognition is built around.  It gives a
small API that can plausibly survive the next ten years of model
churn rather than becoming a catalog of whatever Hugging Face
happens to call this year's tasks.
