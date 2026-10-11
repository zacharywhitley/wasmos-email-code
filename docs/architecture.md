# Cognition Architecture

> **Reader note (2026-09-03):** several crates named in this document
> (`inflect-component-wasmos-host`, `detect-component-wasmos-host`,
> `embed-component-wasmos-host`, `embed-e5-component-wasmos-host`,
> `wasmos-host-primitives-w34`, `wasmos-host-primitives-w47`) have
> been retired or renamed since this doc was written. See
> [`docs/ARCHIVED_CRATES.md`](ARCHIVED_CRATES.md) for the current
> shape. The body below is preserved unmodified as a historical record
> of the architectural stance at the time each section was written.

This document collects the architectural direction for cognition, the semantic
AI component layer for WasmOS. It has two parts:

- **Part I — Semantic AI Components for WasmOS.** The application-facing
  abstraction: operations like `synthesize()`, `transcribe()`, `detect()` packaged
  as WebAssembly components. Inflect TTS is the first reference implementation.
- **Part II — WasmOS Native AI Inference Architecture.** The underlying inference
  capability: ahead-of-time model compilation with TVM, deployed as small
  portable Wasm artifacts, sitting beneath the semantic layer.

Part I defines *what applications see*. Part II defines *what runs underneath*.
They are designed to fit together but are useful independently.

---

# Part I — Semantic AI Components for WasmOS

## Inflect TTS Reference Implementation

### Status

Proposed architecture and implementation plan.

### Objective

Build a portable AI application layer for WasmOS that exposes semantic
operations such as:

- `synthesize()`
- `transcribe()`
- `detect()`
- `locate()`
- `classify()`
- `segment()`
- `embed()`

rather than exposing models, tensors, inference sessions, or framework-specific
runtimes to applications.

The first reference implementation will package Inflect TTS as a WebAssembly
component exposing a high-level speech synthesis operation.

The experiment is explicitly **not** intended to prove that an ONNX model can
execute in a browser. That has already been demonstrated.

The experiment is intended to prove that an entire useful AI operation —
including the substantial amount of preprocessing, orchestration, and
postprocessing surrounding inference — can be encapsulated behind a portable
WebAssembly Component Model interface.

The desired application abstraction is:

```
text -> synthesize() -> audio
```

not:

```
text
 -> JavaScript preprocessing
 -> tensors
 -> ONNX Runtime
 -> tensors
 -> JavaScript postprocessing
 -> audio
```

---

## 1. Motivation

Browser AI deployment is unnecessarily coupled to the framework and runtime used
to execute a model.

Typical deployment stacks resemble:

```
TensorFlow
    -> TensorFlow.js
PyTorch
    -> export
    -> ONNX
    -> ONNX Runtime Web
Hugging Face
    -> Transformers.js
    -> ONNX Runtime Web
Custom
    -> bespoke WebGPU/WebGL/Wasm runtime
```

This leaks implementation details throughout the application.

More importantly, executing a neural network is often only one stage of a much
larger operation.

For object detection, the real operation may resemble:

```
encoded image
    ↓
decode
    ↓
resize / letterbox
    ↓
colorspace conversion
    ↓
normalization
    ↓
tensor construction
    ↓
inference
    ↓
tensor decoding
    ↓
confidence filtering
    ↓
NMS
    ↓
coordinate conversion
    ↓
label mapping
    ↓
detections
```

Likewise, transcription may involve:

```
audio
    ↓
container decoding
    ↓
resampling
    ↓
channel conversion
    ↓
VAD
    ↓
chunking
    ↓
feature extraction
    ↓
inference
    ↓
token decoding
    ↓
timestamp alignment
    ↓
segment merging
    ↓
transcription
```

Today much of this logic becomes Python or JavaScript glue surrounding a
supposedly portable model.

The goal is to make the useful operation itself portable.

---

## 2. Fundamental Abstraction

The model is not the application abstraction.

An application should not generally ask:

```
load_model()
infer()
```

It should ask:

```
detect()
locate()
transcribe()
synthesize()
```

The fact that `detect()` happens to use a neural network internally should be no
more relevant to its caller than the fact that a compression implementation uses
Huffman coding.

This suggests three distinct layers.

### 2.1 Semantic AI interface

Application-facing operations:

```
tegmentum:ai/speech
tegmentum:ai/vision
tegmentum:ai/text
tegmentum:ai/image
```

For example:

```wit
interface speech {
    synthesize: func(text: string) -> audio;
    transcribe: func(audio: audio) -> transcription;
}
```

The exact WIT types remain to be designed.

### 2.2 AI implementation component

A component implements one or more semantic interfaces.

For example:

```
inflect.component.wasm
exports:
    tegmentum:ai/speech.synthesize
```

The component contains the domain-specific machinery required to turn the
semantic request into inference operations and transform the resulting tensors
back into semantic results.

### 2.3 Compute/inference provider

The component may import a lower-level inference capability.

Possible providers include:

```
ONNX Runtime Web
wasi:nn
WebNN
WebGPU
TVM/AOT
native CUDA
ROCm
CoreML
DirectML
remote inference
pure Wasm
```

These are implementation mechanisms rather than application APIs.

---

## 3. Important Capability Distinction

FeatureCreature must **not** treat `wasi:nn` as a WebAssembly runtime feature.

FeatureCreature answers:

> What can this host/runtime physically support?

Examples include:

```
SIMD
threads
memory64
reference types
WebGPU
WebNN
other relevant Wasm/runtime capabilities
```

`wasi:nn`, by contrast, is an installed service/interface.

WasmOS therefore needs to distinguish three concepts.

**Runtime capabilities.** Detected by FeatureCreature. "What can this runtime
do?"

**Installed services.** Provided through WasmOS. "What services are available in
this environment?" Examples:

```
wasi:nn
AI inference provider
filesystem
network
TPM
PKCS#11
etc.
```

**Component requirements.** Declared by a component. "What does this component
require?"

WasmOS composition resolves component requirements against installed providers
and available host capabilities.

Do not collapse these three concepts into one feature registry.

---

## 4. Proposed Architecture

The high-level architecture is:

```
Application
     │
     │ semantic operation
     ▼
┌───────────────────────────────┐
│ Semantic AI Component         │
│                               │
│ preprocessing                 │
│ domain algorithms             │
│ tokenization                  │
│ codecs                        │
│ orchestration                 │
│        │                      │
│        ▼                      │
│ inference provider import     │
│        │                      │
│ postprocessing                │
│ semantic result construction  │
└──────────────┬────────────────┘
               │
               ▼
       AI compute provider
               │
      ┌────────┼────────┐
      ▼        ▼        ▼
    WebGPU   WebNN    Wasm
```

The semantic component should contain as much AI-specific glue as practical.

The browser application should contain essentially none.

---

## 5. First Vertical Slice: Inflect TTS

Use Inflect TTS as the initial reference implementation.

The target operation is:

```
synthesize(text, options) -> audio
```

The component should own the complete TTS pipeline surrounding actual
neural-network execution.

Conceptually:

```
┌─────────────────────────────────────┐
│ inflect.component.wasm              │
│                                     │
│ WIT speech interface                │
│                                     │
│ text normalization                  │
│ tokenization / phonemization        │
│ sequence construction               │
│ model orchestration                 │
│        │                            │
│        ▼                            │
│ inference provider                  │
│        │                            │
│ waveform postprocessing             │
│ audio construction                  │
│                                     │
│ exports synthesize()                │
└─────────────────────────────────────┘
```

The exact Inflect implementation must be inspected before deciding precisely
which stages belong in the component.

The guiding rule is:

> If code exists because Inflect is a TTS system, rather than because the
> browser needs to display or play something, it should preferentially live
> inside the component.

---

## 6. Browser Boundary

The ultimate browser integration should be deliberately boring.

Conceptually:

```js
const speech = await wasmos.get("tegmentum:ai/speech");
const audio = await speech.synthesize(
    "Jeepers creepers, where'd you get those features?"
);
player.play(audio);
```

Browser JavaScript should ideally be limited to:

1. acquiring user/browser input;
2. invoking semantic operations;
3. presenting their results.

For TTS that means:

```
UI
 ↓
string
 ↓
synthesize()
 ↓
audio
 ↓
browser audio playback
```

Tokenization, tensor construction, model-specific preprocessing, inference
orchestration and model-specific postprocessing must not leak into the
application.

---

## 7. Initial WIT Design

Do not prematurely generalize the API around tensors.

Start from the semantic operation.

A first exploratory interface could resemble:

```wit
package tegmentum:ai;
interface speech {
    record synthesis-options {
        // Expand only as required by real implementations.
    }
    record audio {
        sample-rate: u32,
        channels: u32,
        samples: list<float32>,
    }
    synthesize: func(
        text: string,
        options: option<synthesis-options>
    ) -> result<audio, speech-error>;
}
```

This is intentionally provisional.

Investigate whether raw PCM samples, encoded audio, a resource/stream
abstraction, or multiple representations are more appropriate.

Do not contort the semantic API around Inflect-specific implementation details.

---

## 8. Inference Provider Interface

The semantic component needs a mechanism for requesting inference without
depending directly on a particular JavaScript library.

Design an experimental low-level inference interface.

Conceptually:

```wit
interface inference {
    load: func(model: model-artifact) -> result<model, error>;
    invoke: func(
        model: borrow<model>,
        inputs: list<tensor>
    ) -> result<list<tensor>, error>;
}
```

This is illustrative, not normative.

Questions to investigate include:

- tensor representation;
- tensor ownership;
- copying across the component boundary;
- zero-copy opportunities;
- model lifecycle;
- immutable versus mutable model state;
- device selection;
- execution-provider selection;
- asynchronous inference;
- streaming;
- dynamic shapes;
- model metadata;
- provider-specific options;
- precompiled artifacts;
- multiple models within one semantic component.

Avoid designing a universal ML framework during this phase.

Implement only enough abstraction to support the Inflect experiment while
documenting where generalization will eventually be necessary.

---

## 9. Phase 1 Provider: ONNX Runtime Web

The existing browser implementation provides a useful control.

Initially it is acceptable for the architecture to be:

```
Inflect Wasm component
        │
        ▼
generic inference interface
        │
        ▼
ORT Web provider
        │
        ▼
WebGPU
```

This deliberately leaves ONNX Runtime Web underneath the architecture.

The objective of Phase 1 is dependency **encapsulation**, not dependency
**elimination**.

The application must not know that:

- Inflect uses ONNX;
- ONNX Runtime Web exists;
- WebGPU is being used;
- tensors are being passed around internally.

This provides an important architectural seam.

Later:

```
ORT Web provider
```

should be replaceable with:

```
TVM/AOT provider
```

without changing:

```
speech.synthesize()
```

or the Inflect-facing semantic contract.

---

## 10. Phase 2: Move the Glue into Wasm

Inventory every piece of JavaScript used by the existing browser implementation.

Classify each piece as:

```
browser integration
AI/TTS implementation
inference-provider implementation
generic infrastructure
```

Then systematically eliminate AI/TTS-specific JavaScript.

The primary metric for this phase is:

> How much model- or TTS-specific JavaScript remains outside the component?

The desired answer is:

> none

or as close to none as technically reasonable.

This is more important initially than maximizing inference throughput.

---

## 11. Phase 3: Alternative Compute Backend

Once the semantic boundary works using ORT Web, replace or supplement the
inference provider.

The preferred investigation is TVM/AOT compilation.

Potential pipeline:

```
Inflect model
     ↓
ONNX / source representation
     ↓
TVM
     ↓
optimization
     ↓
AOT compilation
     ↓
Wasm kernels / runtime artifact
```

The key architectural test is:

```
Application: unchanged
WIT speech API: unchanged
Inflect semantic behavior: unchanged
Inference provider: replaced
```

If replacing ORT requires substantial changes above the inference-provider
boundary, the abstraction needs further work.

---

## 12. Model Build Pipeline

Longer term, model frameworks should primarily exist on the build side.

For example:

```
PyTorch ─────┐
TensorFlow ──┤
JAX ─────────┤
ONNX ────────┼── build/compile ──> AI component
TVM IR ──────┤
MLIR ────────┘
```

The runtime application should not inherit the model-authoring framework.

A future UX might resemble:

```
teg ai build inflect \
    --target browser \
    --output inflect.component.wasm
```

The implementation may internally use ONNX, TVM, MLIR, framework exporters, etc.

Those are build-system details.

---

## 13. AI Components, Not Model Components

Terminology matters here.

Do not call the resulting artifact a "model component" unless referring
specifically to an internal artifact.

The externally meaningful concept is an:

> AI component

A component can contain:

- zero models;
- one model;
- several models;
- codecs;
- tokenizers;
- DSP;
- image processing;
- algorithms;
- state machines;
- model-selection logic;
- postprocessing;
- model weights;
- application-specific AI logic.

For example:

```
object-detector.component.wasm
```

might export:

```
detect(image) -> Detection[]
```

while internally performing:

```
JPEG decode
resize
normalize
tensor creation
model invocation
tensor decode
NMS
label lookup
coordinate conversion
```

Similarly:

```
transcriber.component.wasm
```

might contain an entire speech-processing pipeline.

The portable artifact represents the capability, not merely the neural network.

---

## 14. Future Semantic Interfaces

Inflect should establish the pattern rather than dictate the entire API.

Interfaces landed and interfaces still hypothetical:

```
tegmentum:ai/speech
    synthesize()     -- implemented (Milestone 4, wit/speech.wit)
    transcribe()     -- future
tegmentum:ai/vision
    detect()         -- implemented (Milestone 10, wit/vision.wit)
    locate()         -- future
    classify()       -- future
    segment()        -- future
tegmentum:ai/embed
    embed()          -- implemented (Milestone 11, wit/embed.wit)
                        - nomic-embed-text-v1.5 (Apache-2.0, 768-dim,
                          matryoshka, four task prefixes) via
                          crates/embed-component/ + world embedder.
                        - intfloat/e5-small-v2 (MIT, 384-dim, two
                          task prefixes) via crates/embed-e5-component/
                          + world embedder-e5 (Milestone 12 —
                          second implementation of the same seam
                          with WIT diff = 0).
tegmentum:ai/text
    classify()       -- future
tegmentum:ai/image
    caption()        -- future
```

The three shipped interfaces (`speech`, `vision`, `embed`) reuse the
same `tegmentum:ai/inference` seam without modification —
`wit/inference.wit` has stayed byte-identical since M5. See
`docs/milestone-11-completion.md` §2.3 for the third-workload
validation, and `docs/milestone-12-completion.md` §2.3 for the
fourth-workload validation via the second embed implementation.

Of particular interest is:

```
locate(image, query)
```

because it demonstrates why a semantic AI component is richer than a model
wrapper.

A `locate()` implementation might internally compose:

```
image
  ↓
vision encoder ──────────┐
                         │
query                     │
  ↓                       │
tokenizer                  │
  ↓                       │
text encoder ──────────────┤
                          ↓
                   similarity/search
                          ↓
                   region processing
                          ↓
                     Location[]
```

The semantic operation may therefore orchestrate several models and substantial
conventional software.

That complexity belongs behind the component boundary.

---

## 15. Relationship to ONNX

ONNX remains useful.

However, ONNX should be treated primarily as:

- an interchange format;
- an input to the build system;
- potentially an internal runtime representation.

It should not determine the application architecture.

ONNX naturally describes approximately:

```
Tensor[] -> computational graph -> Tensor[]
```

A WebAssembly component can describe:

```
Audio -> Transcription
Image -> Detection[]
Text -> Audio
```

This is the additional semantic layer we want.

---

## 16. Relationship to WasmOS

This architecture should integrate with existing WasmOS mechanisms rather than
becoming an independent AI runtime.

AI components should eventually inherit normal WasmOS functionality:

- component composition;
- capability management;
- service discovery;
- logging;
- audit logging;
- artifact distribution;
- signing;
- FortuneCookie authorization;
- resource limits;
- lifecycle management;
- local/remote execution;
- CPU/GPU/provider selection;
- introspection.

For example:

```
WasmOS init
   │
   ├── FeatureCreature
   │      └── discovers host capabilities
   │
   ├── service registry
   │      └── discovers installed providers
   │
   ├── AI provider
   │
   └── Inflect component
          └── requires inference capability
```

The WasmOS composition machinery resolves the dependency.

---

## 17. Introspection

The resulting composition should be inspectable.

For example:

```
tegmentum:ai/speech
    implementation: inflect-v2
    component: inflect.component.wasm
    dependencies:
        inference
    resolved inference provider:
        ort-web
    provider backend:
        webgpu
    host capabilities:
        wasm-simd
        threads
        webgpu
```

This is particularly important because WasmOS may dynamically compose services
according to host capabilities and installed providers.

Users need to be able to answer:

> What implementation did I actually get?

---

## 18. Implementation Work Plan

### Milestone status snapshot

Milestones 1–12 have landed. Concise status; see the per-milestone
`docs/milestone-N-completion.md` for reconciliation against each plan.

| # | Title | Status | Completion doc |
| :- | :- | :- | :- |
| 1 | Baseline | Landed | `docs/milestone-1-baseline.md` |
| 2 | Pipeline decomposition | Landed | `docs/milestone-2-decomposition.md` |
| 3 | Speech WIT | Landed | `docs/milestone-3-speech-wit.md` |
| 4 | Inflect component | Landed | `docs/milestone-4-completion.md` |
| 5 | Inference-provider seam | Landed | `docs/milestone-5-completion.md` |
| 6 | Browser demo | Landed | `docs/milestone-6-completion.md` |
| 7 | WasmOS integration | Landed (partial gates 4/5/6) | `docs/milestone-7-completion.md` |
| 8 | JavaScript elimination | Landed (three documented exceptions) | `docs/milestone-8-completion.md` |
| 9 | Alternative provider (TVM/AOT) | Landed (gates 1–7 pass; native TVMFFI + `--tune` autotuning; `--trials-per-task` followup reaches 46× decoder speedup) | `docs/milestone-9-completion.md` |
| 9.7 | Inflect micro model | Landed | `docs/milestone-9.7-completion.md` |
| 10 | Second workload (`detect`) | Landed | `docs/milestone-10-completion.md` |
| 11 | Third workload (`embed`, nomic + `hf:tokenizers`) | Landed | `docs/milestone-11-completion.md` |
| 12 | Second implementation of `tegmentum:ai/embed` (e5-small-v2) | Landed (WIT diff = 0; fourth workload validating the `tegmentum:ai/inference` seam) | `docs/milestone-12-completion.md` |

Interfaces added since M7: `wit/vision.wit` (M10), `wit/embed.wit`
(M11), `wit/deps/host-onnx-runtime/onnx-runtime.wit` (extracted to
neutral `wit-packages/host-onnx-runtime/` — see
`docs/host-onnx-runtime-plan.md`), `wit/deps/host-tvm-runtime/tvm-runtime.wit`
(the TVM-side sibling — `host:tvm-runtime@0.1.0` — extracted to
`wit-packages/host-tvm-runtime/`; see `docs/host-tvm-runtime-plan.md`),
`wit/deps/hf-tokenizers/tokenizer.wit` (M11 revised; the Layer-2
tokenizer bundle now ships as a vendored pre-built `.wasm` at
`crates/tokenizer-component/reference/`, built from the pinned commit
of the sibling `~/git/tokenizers-wasm/` — see
`docs/tokenizer-component-artifact.md`).

Follow-ups landed since M11:

- **`host:tvm-runtime@0.1.0`** — Layer-1 primitive paralleling
  `host:onnx-runtime`. `session::run` is positional (not named) because
  TVM's Relax VM `main` takes positional parameters; the wasm provider
  maps name↔position from its own copy of `graph-io.json`.
  `scripts/compose.sh` grew an `inflect-tvm` mode producing
  `inflect.composed.tvm.wasm`.
- **Path A `wasmos-linked` drivers for detect and embed** — parallels
  the existing Inflect driver at
  `crates/{detect,embed}-component-wasmos-linked/`; same composed
  artifacts, `wasmos-runtime` in the driver seat.
- **`inference-provider-ort` bundle-shape autodetect** — one wasm
  provider now satisfies `tegmentum:ai/inference` for Inflect
  (encoder + decoder), Detect (single `model.onnx`), and Embed (single
  `model.onnx`); `load(name)` probes the model directory.
- **`tokenizer-component` vendored artifact** — `scripts/compose.sh`
  no longer needs a live `~/git/tokenizers-wasm/` checkout for the
  default embed compose. Override via `TOKENIZER_COMPONENT_WASM=...`.
- **CI Strategy 2** — `test-with-models` job fetches Nomic embed
  and a public YOLOv8n mirror and runs the two numerics-gate e2es.
  Inflect nano/micro and TVM tolerance-band e2es remain local-only;
  see README §CI for the coverage matrix.
- **`wasmos-host-primitives-w{34,47}` shared crates** — the ADR-0004
  Layer-1 `host:onnx-runtime@0.1.0` + `host:tvm-runtime@0.1.0`
  primitives extracted into two crates (~1155 LOC of duplicated
  bindgen + Host + tensor-conversion slabs collapsed into a single
  home each). Two crates rather than one because wasmtime 34's
  `Linker<T>` and wasmtime 47's `Linker<T>` are major-incompatible
  types that can't co-resolve in one build; the source is byte-similar
  and parametrised on the bindgen-syntax delta. Consumers migrated:
  `inflect-component-wasmos-host` (w34); the `*-wasmos-linked` trio
  for Inflect / Detect / Embed (w47). The Inflect wasmos-linked
  driver also backfilled TVM support as part of the migration.
- **TVM sidecar bundles promoted to `cognition-models/`** — TVM-compiled
  `encoder.so` + `decoder.so` bundles now live in the sibling
  `cognition-models` git repo at `inflect-tvm/<model>/<target>/`
  (was previously scratch under the `inflect-tts` sibling). Discovery
  via `INFLECT_TVM_MODEL_DIR` / `INFLECT_MICRO_TVM_MODEL_DIR` — see
  `docs/tvm-sidecar-strategy.md`.

### Milestone 1 — Baseline

Clone and run the existing Inflect browser implementation.

Document:

- model artifacts;
- ONNX Runtime configuration;
- execution providers;
- preprocessing;
- tokenization/phonemization;
- tensor construction;
- model invocation;
- postprocessing;
- waveform generation;
- browser playback;
- all JavaScript dependencies.

Establish functional and performance baselines.

### Milestone 2 — Pipeline decomposition

Produce an explicit execution graph showing every stage from input string to
browser audio playback.

Classify every stage as:

```
browser
semantic component
inference provider
generic WasmOS service
```

This document becomes the migration map.

### Milestone 3 — Speech WIT

Implement the minimal WIT interface required for:

```
synthesize(text) -> audio
```

Avoid unnecessary generalization.

### Milestone 4 — Inflect component

Move all practical TTS-specific processing into WebAssembly.

Produce:

```
inflect.component.wasm
```

exporting the speech interface.

### Milestone 5 — Inference provider seam

Introduce the smallest useful generic inference-provider interface.

Implement an ORT Web-backed provider.

Verify that the Inflect component has no direct ORT Web dependency.

### Milestone 6 — Browser demo

Build a minimal demonstration application.

The application should contain no Inflect-specific AI logic.

Target application logic:

```
get speech service
call synthesize()
play result
```

### Milestone 7 — WasmOS integration

Register the speech component and inference provider as WasmOS services.

Integrate:

- service discovery;
- capability resolution;
- logging;
- introspection.

### Milestone 8 — JavaScript elimination

Audit remaining JavaScript.

Move every remaining AI-specific operation into Wasm unless there is a
documented technical reason it must remain host-side.

Record unavoidable host dependencies explicitly.

### Milestone 9 — Alternative provider

Investigate replacing ORT Web with TVM/AOT or another provider.

The semantic API must remain unchanged.

### Milestone 10 — Second semantic workload

After TTS works, implement either:

```
transcribe()
```

or:

```
detect()
```

Prefer whichever workload most strongly tests assumptions discovered during
Inflect implementation.

---

## 19. Success Criteria

The Inflect experiment succeeds if all of the following are true.

**Semantic abstraction.** Application code deals with:

```
synthesize()
```

rather than models or tensors.

**Glue encapsulation.** Model-specific preprocessing and postprocessing execute
inside WebAssembly.

**Framework isolation.** Application code has no dependency on:

```
ONNX
ONNX Runtime
TensorFlow
PyTorch
TVM
```

**Provider isolation.** Changing the inference provider does not change the
semantic application API.

**Browser portability.** The system executes in a browser using WasmOS.

**Inspectability.** WasmOS can report which component, provider and underlying
execution backend were selected.

**Minimal host glue.** Browser JavaScript is concerned with browser interaction
rather than AI implementation.

---

## 20. Non-Goals for the First Implementation

Do not attempt initially to:

- create a universal tensor specification;
- replace every AI runtime;
- support every model format;
- design every future semantic AI interface;
- optimize every copy across the component boundary;
- support every accelerator;
- outperform native ORT Web;
- solve training;
- run PyTorch or TensorFlow themselves in Wasm;
- turn WasmOS into a new ML framework.

The first goal is much narrower:

> Prove that a complete useful AI capability can be packaged as a semantic
> WebAssembly component while hiding model/runtime-specific machinery from the
> application.

Inflect TTS is the reference workload for proving that proposition.

---

## 21. Architectural Principle

The central rule for implementation decisions should be:

> **Expose the operation, encapsulate the model.**

Applications want:

```
locate()
detect()
transcribe()
synthesize()
```

They do not fundamentally want:

```
load_model()
create_tensor()
run_inference()
```

Models, tensors, inference engines and accelerator backends are machinery used
to implement those operations.

WebAssembly Components provide the general-purpose portable execution
environment needed to package not merely the neural network, but the complete
software capability surrounding it.

That is the abstraction this implementation should validate.

---

# Part II — WasmOS Native AI Inference Architecture

## Status

- **Priority:** High / P0 WasmOS capability
- **Objective:** Provide WasmOS and Tegmentum with a high-performance, portable
  AI inference solution based on ahead-of-time model compilation and minimal
  WebAssembly runtime machinery.

## 1. Executive Summary

WasmOS needs a first-class AI inference capability.

The objective is **not** to run PyTorch, TensorFlow, TVM's compiler stack, model
training, or other heavyweight ML infrastructure inside WebAssembly. Training
and model compilation are performance-sensitive development/build activities and
can remain native.

Instead, Tegmentum should adopt the following architectural principle:

> **Training framework in; optimized inference component out.**

The proposed pipeline is:

```
PyTorch / ONNX / other model source
                │
                ▼
       Native build environment
                │
                ▼
              TVM
      Relax / TIR / optimization
      scheduling / autotuning
                │
                ▼
      target-specific compilation
                │
        ┌───────┴────────┐
        ▼                ▼
   Wasm CPU code     GPU artifacts
        │                │
        └───────┬────────┘
                ▼
      WasmOS model package
                │
════════════════╪════════════════
                │ deployment
                ▼
             WasmOS
                │
       inference interface
                │
       ┌────────┼─────────┐
       ▼        ▼         ▼
   Wasm CPU   WebGPU   accelerator
    SIMD      service    service
```

TVM is attractive here specifically as an **offline tensor compiler and
optimizer**, not as the runtime architecture exposed by WasmOS.

The existing `yanghaku/tvm-rt-wasm` project is important prior art and
potentially useful bootstrap code. It demonstrates that TVM-produced artifacts
can be executed by a relatively small C implementation rather than deploying the
complete TVM stack.

However, its browser implementation relies heavily on Emscripten for
JavaScript/WebGPU interoperability. Tegmentum should replace that architecture
with explicit Wasm Component Model/WIT interfaces.

The desired result is:

> Use heavyweight native tooling to compile and optimize models, then deploy
> small, deterministic, portable Wasm components requiring only the capabilities
> necessary for inference.

---

## 2. Background: What TVM Actually Is

TVM can be difficult to categorize because it contains multiple generations of
compiler, optimizer, runtime, and execution infrastructure.

For this project, the useful mental model is:

> TVM is roughly LLVM for tensor programs.

Another practical comparison is:

> TVM is similar to TensorRT generalized across multiple hardware targets, with
> substantially more of the compiler and optimization infrastructure exposed.

TensorRT roughly provides:

```
PyTorch / ONNX
      │
      ▼
   TensorRT
      │
      ├── graph optimization
      ├── operator fusion
      ├── kernel selection
      ├── precision selection
      └── hardware tuning
      │
      ▼
  NVIDIA GPU
```

TVM generalizes the compiler portion:

```
Model
  │
  ▼
high-level tensor representation
  │
  ▼
graph transformations
  │
  ▼
tensor/loop lowering
  │
  ▼
scheduling + optimization
  │
  ▼
target-specific code generation
  │
  ├── CPU
  ├── CUDA
  ├── WebGPU
  └── other accelerators
```

TVM is therefore **not** fundamentally equivalent to PyTorch.

PyTorch primarily provides model authoring, tensor operations, autograd,
training semantics, and increasingly its own compiler stack.

TVM can consume model computations originating in systems such as PyTorch and
replace portions of the compilation/backend architecture.

For Tegmentum, however, this integration is mostly irrelevant.

> We are not interested in running PyTorch training under WebAssembly.

---

## 3. Scope: Inference, Not Training

WasmOS AI support should be explicitly inference-oriented.

**Out of scope:**

- model training inside Wasm
- PyTorch runtime deployment
- TensorFlow runtime deployment
- autograd
- Python runtime dependencies
- TVM compiler deployment
- runtime model optimization requiring the full compiler
- recreating general-purpose ML development environments inside WasmOS

**In scope:**

- ahead-of-time model compilation
- inference
- CPU/SIMD execution
- WebGPU execution
- optional accelerator providers
- portable Wasm components
- small deployment runtimes
- model packaging
- target/capability selection
- stable high-level inference APIs

Training and compilation remain native because they are computationally
expensive and there is little architectural value in forcing them into
WebAssembly.

The deployment boundary should therefore be explicit:

```
                 DEVELOPMENT / BUILD
PyTorch
   │
   ▼
model export
   │
   ▼
ONNX / supported representation
   │
   ▼
TVM
   │
   ├── graph optimization
   ├── lowering
   ├── scheduling
   ├── autotuning
   └── code generation
   │
   ▼
optimized inference artifact
══════════════ DEPLOYMENT BOUNDARY ══════════════
                   WasmOS
optimized inference component
            │
            ▼
         execute
```

Everything above the boundary can be heavyweight.

Everything below it should be as small and deterministic as practical.

---

## 4. ONNX and TVM Have Different Roles

ONNX should **not** be viewed as an alternative to TVM in this architecture.

ONNX is principally an interchange/model representation.

TVM is a compiler.

A useful pipeline is therefore:

```
PyTorch
   │
   ▼
 ONNX
   │
   ▼
  TVM
   │
   ▼
optimized inference artifact
```

This gives each layer a narrow responsibility:

| Layer | Responsibility |
| --- | --- |
| PyTorch | Model authoring/training |
| ONNX | Model interchange |
| TVM | Compilation and optimization |
| Wasm component | Deployment artifact |
| WasmOS | Runtime/capability environment |

ONNX Runtime can perform substantial graph optimization and supports
reduced/minimal deployment configurations, but its architectural model still
revolves around deploying ONNX Runtime and selecting execution providers at
runtime.

That is useful, but it is not as aggressive a separation as desired here.

The Tegmentum preference should be:

> Move as much work as possible from runtime to build time.

TVM provides a promising route for doing that.

---

## 5. Why TVM Fits Tegmentum

TVM's broad platform can appear overly complicated, and Tegmentum should not
adopt TVM wholesale.

Instead, use the portion that provides clear value:

```
semantic tensor computation
          │
          ▼
       compiler
          │
          ▼
optimization/search
          │
          ▼
target-specific executable
```

TVM can perform operations including:

- graph transformations
- constant folding
- operator fusion
- tensor layout transformation
- loop transformation
- vectorization
- scheduling
- memory optimization
- target-specific lowering
- kernel generation
- autotuning/search

The important conceptual distinction is between:

```
WHAT
matrix multiplication
```

and:

```
HOW
tile dimensions
loop order
SIMD width
thread allocation
memory layout
GPU workgroup layout
shared memory strategy
kernel fusion
```

TVM can progressively lower the former into an optimized version of the latter.

This also has conceptual overlap with Metabolix.

TVM searches/optimizes implementation parameters for tensor programs according
to hardware performance.

Metabolix generalizes optimization toward arbitrary application parameters,
objectives, constraints, gradients, mathematical programming, and other
optimization mechanisms.

The systems should remain separate, but TVM is an informative specialized
example of the broader "compile/search/optimize before execution" philosophy.

---

## 6. Assessment of tvm-rt-wasm

Repository: `yanghaku/tvm-rt-wasm`

**Post-M13 (2026-08-06)**: this assessment section was written before
Milestone 13. The concrete outcome — cognition forked
`yanghaku/tvm-rt-wasm` to `tegmentum/tvm-rt-wasm@port/tvm-0.25` and
brought it forward from its 2023 TVM-0.12 snapshot to TVM 0.25 (Relax
VM only, CPU only, no WebGPU/CUDA) — is documented in
[`milestone-13-completion.md`](milestone-13-completion.md). The
subsections below (§6, §7, §18) preserve the pre-port assessment
verbatim as historical context; where they speculate about scope,
`milestone-13-completion.md` §4 has the measured LoC and ABI-drift
numbers.

This project should be investigated as both prior art and a possible
implementation starting point.

It is significant because it does **not** simply compile the complete upstream
TVM platform into WebAssembly.

Instead, it implements a relatively small TVM-compatible runtime/executor in C.

The repository contains implementations for:

- TVM runtime core
- Graph Executor
- AOT Executor
- Relay VM
- Relax VM
- CPU execution
- CUDA support
- WebGPU support

It supports two distinct WebAssembly deployment paths:

```
wasi-sdk
   │
   └── Wasm CPU
        └── Wasmtime / Wasmer / WasmEdge / etc.
Emscripten
   │
   ├── Wasm CPU
   └── WebGPU
        └── browser / Node
```

This distinction is important.

The core TVM runtime is not intrinsically dependent upon Emscripten.

---

## 7. Why tvm-rt-wasm Uses Emscripten

The browser WebGPU implementation uses Emscripten primarily as a
Wasm-to-JavaScript interoperability mechanism.

Its WebGPU implementation uses mechanisms such as:

```
EM_JS
EM_ASYNC_JS
```

to invoke browser APIs from C.

Conceptually:

```
TVM runtime C
      │
      ▼
Emscripten-generated Wasm
      │
      ▼
embedded JavaScript bridge
      │
      ▼
navigator.gpu
      │
      ▼
WebGPU
```

The implementation creates JavaScript-side maps containing objects such as:

- GPU devices
- GPU buffers
- compute pipelines

Integer handles are passed back into the Wasm runtime.

Memory transfers interact with Emscripten's Wasm heap, e.g.:

```
HEAPU8
```

The build also relies on substantial Emscripten runtime machinery, including
concepts such as:

```
MAIN_MODULE
ALLOW_MEMORY_GROWTH
MODULARIZE
SINGLE_FILE
ASYNCIFY
```

Asyncify is particularly relevant because WebGPU exposes asynchronous
operations while the C-facing runtime interfaces are often synchronous.

This architecture is reasonable for a standalone browser project, but it is not
the architecture Tegmentum should adopt.

---

## 8. Replace Emscripten with WIT

The interesting observation is that `tvm-rt-wasm` has effectively already
discovered a useful accelerator abstraction.

Its WebGPU C layer contains operations conceptually resembling:

```
DeviceGet
DeviceFree
MemoryAlloc
MemoryFree
MemoryCopyHtoD
MemoryCopyDtoH
MemoryCopyDtoD
FunctionCreate
FunctionRun
FunctionFree
```

These should **not** be implemented as `EM_JS`.

They should become a capability interface.

For example, conceptually:

```wit
interface compute {
    resource device;
    resource buffer;
    resource kernel;
    get-device: func() -> result<device>;
    allocate: func(
        device: borrow<device>,
        size: u64
    ) -> result<buffer>;
    upload: func(
        buffer: borrow<buffer>,
        data: list<u8>
    ) -> result<()>;
    download: func(
        buffer: borrow<buffer>
    ) -> result<list<u8>>;
    compile: func(
        device: borrow<device>,
        program: string
    ) -> result<kernel>;
    dispatch: func(
        kernel: borrow<kernel>,
        buffers: list<borrow<buffer>>,
        x: u32,
        y: u32,
        z: u32
    ) -> result<()>;
}
```

This is illustrative rather than the final interface.

The resulting architecture becomes:

```
         inference component
                 │
                 ▼
          accelerator WIT
                 │
       ┌─────────┼─────────┐
       ▼         ▼         ▼
 Browser      native     other
 WebGPU       WebGPU     accelerator
 host         host       provider
```

This removes:

- Emscripten
- `EM_JS`
- `EM_ASYNC_JS`
- JS globals
- fake pointer/handle conventions
- direct `HEAPU8` manipulation
- Emscripten FS dependencies
- browser assumptions in model execution
- potentially Asyncify

It also turns accelerator access into an explicit WasmOS capability.

---

## 9. WasmOS Public Inference Interface

TVM should never appear in the public application-facing API.

Applications should request semantic inference operations.

At the lowest generic level, something approximately like:

```wit
interface inference {
    resource model;
    load: func(name: string) -> result<model>;
    infer: func(
        model: borrow<model>,
        inputs: list<tensor>
    ) -> result<list<tensor>>;
}
```

A separate tensor interface/type system should describe:

- element type
- shape
- dimensions
- memory representation
- ownership
- possibly device placement
- possibly quantization metadata

The exact tensor representation requires design work.

The important rule is:

> The public interface describes inference, not TVM.

TVM is an implementation mechanism.

This allows future providers:

```
                inference.wit
                     │
       ┌─────────────┼─────────────┐
       ▼             ▼             ▼
     TVM AOT      ONNX Runtime    custom
     provider       provider      kernels
```

Applications remain unchanged.

---

## 10. Prefer Semantic AI APIs Above Raw Inference

The generic tensor inference API is necessary infrastructure, but it should not
necessarily become the primary developer experience.

Tegmentum's broader AI architecture should expose semantic operations such as:

```
detect(...)
locate(...)
classify(...)
embed(...)
transcribe(...)
generate(...)
segment(...)
```

rather than forcing every application to understand:

```
tensor → model → tensor
```

The inference layer therefore sits underneath higher-level AI capabilities:

```
application
    detect(image)
         │
         ▼
 detection service/component
         │
         ▼
 inference interface
         │
         ▼
 optimized model component
         │
         ▼
 compute backend
```

This also provides a natural home for the substantial non-inference glue
surrounding real-world models:

- preprocessing
- image normalization
- tokenization
- audio framing
- feature extraction
- postprocessing
- non-maximum suppression
- decoding
- label mapping
- coordinate transformations

Where practical, this glue should also be compiled into WebAssembly rather than
implemented as application-side JavaScript.

A deployable AI capability should therefore ideally be:

```
model + preprocessing + postprocessing + semantic interface
```

rather than merely a tensor kernel.

---

## 11. AOT First

`tvm-rt-wasm` supports multiple TVM execution models, but Tegmentum should
initially optimize for AOT inference.

Do **not** begin by attempting to support every TVM runtime format.

Initial preference:

```
model
  │
  ▼
TVM
  │
  ▼
AOT compilation
  │
  ▼
static model/kernel artifacts
  │
  ▼
minimal executor
```

Initially deprioritize:

- Relay VM
- Relax VM
- dynamic compilation
- arbitrary TVM runtime module loading
- general TVM compatibility

Graph Executor support may be useful during bootstrap or for models that cannot
immediately use the desired AOT path, but should not dictate the architecture.

The objective is:

> Compile away as much runtime machinery as possible.

---

## 12. FeatureCreature Integration

FeatureCreature should participate in inference backend/artifact selection.

Relevant capabilities may include:

- Wasm SIMD
- relaxed SIMD
- threads
- memory features
- WebGPU availability
- WasmOS accelerator services

Important distinction:

FeatureCreature should detect WebAssembly/runtime capabilities.

It should **not** claim that something such as `wasi:nn` exists merely because
the underlying Wasm runtime could theoretically support it.

`wasi:nn` is a host-provided service/capability and should be discovered through
WasmOS service/capability discovery.

The model package may contain several variants:

```
model/
├── manifest
├── baseline.component.wasm
├── simd.component.wasm
├── simd-threads.component.wasm
└── webgpu.component.wasm
```

WasmOS can select the best compatible implementation according to:

```
FeatureCreature runtime capabilities
              +
WasmOS installed services
              +
model requirements
              ↓
       implementation selection
```

This avoids runtime JIT compilation.

---

## 13. Model Package

Define a WasmOS model package containing:

```
model/
├── manifest
├── components/
│   ├── baseline.component.wasm
│   ├── simd.component.wasm
│   └── webgpu.component.wasm
├── metadata/
└── assets/
```

The manifest should eventually describe:

- model identity
- version
- input/output semantic types
- tensor shapes/types where relevant
- available implementations
- required Wasm features
- required WasmOS capabilities
- accelerator requirements
- model provenance
- compiler version
- optimization/tuning information
- target assumptions
- integrity hashes
- signatures
- licenses
- associated labels/tokenizers/assets

This can eventually integrate with Tegmentum's artifact/CAS infrastructure.

---

## 14. Citadel and FortuneCookie Integration

Model execution should naturally participate in WasmOS capability security.

Potential model package requirements include:

- signed artifacts
- trusted model provenance
- permitted accelerator access
- permitted filesystem/network access
- memory/resource constraints
- auditability

FortuneCookie/Citadel can eventually control capabilities such as:

```
model may:
    use WebGPU
    allocate <= X memory
    access model asset Y
    invoke service Z
model may not:
    access network
    access arbitrary filesystem
    invoke unrelated WasmOS services
```

AI models therefore become ordinary capability-constrained WasmOS workloads
rather than privileged runtime plugins.

---

## 15. Developer Experience

The compiler complexity should be hidden.

A desired eventual UX could resemble:

```
teg model build model.onnx \
    --target wasmos \
    --optimize \
    --variants baseline,simd,webgpu
```

Result:

```
model/
├── manifest
├── baseline.component.wasm
├── simd.component.wasm
└── webgpu.component.wasm
```

Execution:

```
wasmos model run model
```

or through a programmatic semantic API.

Developers should not need to understand:

- Relax
- Relay
- TIR
- MetaSchedule
- TVM executors
- TVM runtime registry internals
- Emscripten
- Asyncify
- WebGPU JS plumbing

These are compiler implementation details.

---

## 16. Native Build Toolchain Is Acceptable

Do not constrain the build toolchain to WebAssembly.

Model compilation is inherently performance-sensitive and frequently depends on
substantial native compiler infrastructure.

The build system may therefore depend upon:

- native TVM
- LLVM
- Python tooling if required by TVM
- PyTorch
- ONNX tooling
- GPU compiler/toolchain support
- native autotuning
- substantial CPU/GPU resources

This is acceptable.

The optimization objective applies to the deployed artifact, not necessarily to
the build machine.

This follows the same philosophy as ordinary native compilation:

```
huge compiler toolchain
        ↓
small executable
```

There is no requirement that the compiler itself be deployable alongside the
resulting application.

---

## 17. Initial Proof of Concept

The first milestone should be deliberately narrow.

### Goal

Demonstrate:

```
PyTorch/ONNX
     │
     ▼
native TVM
     │
     ▼
AOT compilation
     │
     ▼
WebAssembly
     │
     ▼
minimal TVM-compatible runtime
     │
     ▼
Wasmtime
     │
     ▼
correct inference result
```

### Constraints

The proof should execute without:

- PyTorch runtime
- Python runtime
- ONNX Runtime
- Emscripten
- JavaScript
- browser dependencies
- TVM compiler runtime

Start CPU-only.

Prefer a small, well-understood model for which inference output can easily be
verified against a reference implementation.

### Measure

- resulting Wasm artifact size
- required imports
- initialization time
- inference latency
- memory consumption
- runtime code size
- correctness relative to native reference
- SIMD opportunities

This establishes the architectural spine before WebGPU complicates the problem.

---

## 18. tvm-rt-wasm Fork/Extraction Investigation

Parallel to the proof of concept, inspect `tvm-rt-wasm` to determine what can be
reused.

Specifically classify its code into:

### Keep or adapt

- TVM C runtime ABI compatibility
- core runtime
- AOT executor
- graph executor if necessary
- DLPack handling
- CPU implementation
- model loading/parsing logic
- useful accelerator abstractions

### Evaluate

- Relax VM
- Relay VM
- runtime registry
- dynamic loading assumptions
- allocator
- tensor ownership
- error handling

### Replace

- Emscripten packaging
- `EM_JS`
- `EM_ASYNC_JS`
- JavaScript global state
- Emscripten FS
- `HEAPU8`
- JS-side GPU handle maps
- Asyncify-dependent API design
- browser-specific host assumptions

The result may be either:

1. a maintained Tegmentum fork; or
2. a clean-room/minimal implementation informed by the project.

Make that decision after determining the actual reusable code surface.

---

## 19. Accelerator Architecture

Do not make WebGPU special inside the inference runtime.

Instead establish a generic capability boundary:

```
                   model executor
                         │
                         ▼
                compute capability
                         │
          ┌──────────────┼──────────────┐
          ▼              ▼              ▼
       CPU/SIMD        WebGPU       native/GPU
```

The CPU path may simply execute directly inside the model component.

Accelerators requiring host resources should be services.

Potential future providers include:

- WebGPU
- native `wgpu`
- CUDA
- ROCm
- `wasi:nn`
- browser-specific acceleration
- cloud inference accelerators

The public model interface must remain independent of these providers.

---

## 20. WebGPU Phase

Once CPU AOT inference works, implement WebGPU without Emscripten.

Investigate whether TVM can emit the required GPU shader/kernel artifacts
independently of its Emscripten runtime integration.

Then provide the required device/buffer/kernel operations through a WIT service.

Browser:

```
TVM-produced model component
          │
          ▼
      compute WIT
          │
          ▼
 WasmOS browser host
          │
          ▼
     navigator.gpu
```

Native:

```
same model interface
          │
          ▼
      compute WIT
          │
          ▼
native WebGPU/wgpu host
```

The guest should not know which environment provides the accelerator.

---

## 21. Interaction with WasmCM

WasmCM is important because the inference architecture should work even when
the underlying engine does not natively implement the complete Component Model.

Inference components should target the WasmOS component/service abstraction.

WasmCM can provide the necessary composition environment where required.

This preserves portability across:

- Wasmtime
- WAMR
- browser runtimes
- other Wasm engines
- WasmOS environments

The inference implementation should therefore avoid depending directly upon
Wasmtime-specific component behavior.

---

## 22. Relationship to WasmOS Init

The WasmOS init process should discover available inference capabilities during
system construction.

Conceptually:

```
init
 │
 ├── FeatureCreature
 │
 ├── logging
 ├── audit
 ├── WasmCM
 ├── component orchestrator
 ├── accelerator services
 ├── inference service
 └── other WasmOS services
```

System introspection should expose:

- available inference provider(s)
- available accelerator provider(s)
- supported Wasm capabilities
- supported model formats/packages
- selected model variants
- resource constraints

This should be visible through the same WasmOS graph/introspection facilities
being developed for the rest of system initialization.

---

## 23. Relationship to WasmOS Migration/Offload

The emerging WasmOS snapshot/migration work creates an interesting longer-term
possibility.

A workload could conceptually:

```
browser
   │
   │ local inference
   ▼
WasmOS instance
   │
   │ expensive operation
   ▼
server WasmOS
   │
   │ accelerated inference
   ▼
browser
```

Do not couple the initial inference design to migration.

However, ensure model state and accelerator resources have explicit ownership
boundaries so that future migration/offload is not made unnecessarily difficult.

GPU/device resources should be considered nonportable capabilities that must be
recreated/rebound after migration.

---

## 24. Testing Strategy

Create a conformance suite early.

Each test model should have reference inputs and expected outputs.

Run identical tests against:

```
native framework reference
TVM native
TVM → Wasm baseline
TVM → Wasm SIMD
TVM → WebGPU
```

Validate:

- numerical correctness
- tolerances
- shape correctness
- dtype handling
- deterministic behavior where expected
- error handling
- memory safety
- repeated invocation
- concurrent models
- initialization/destruction
- resource cleanup

Performance benchmarks should distinguish:

```
compile time
package size
cold initialization
warm initialization
single inference
steady-state throughput
memory usage
host/guest boundary overhead
accelerator transfer overhead
```

---

## 25. Performance Principle

Do not optimize solely for raw kernel speed.

For browser and edge inference, total execution cost includes:

```
preprocessing
    +
host/guest crossings
    +
tensor copies
    +
device upload
    +
kernel execution
    +
device download
    +
postprocessing
```

The architecture should aggressively avoid unnecessary serialization and copies.

Where possible:

- retain tensors in guest memory for CPU execution
- retain buffers on accelerator devices across operations
- avoid GPU→CPU round trips
- fuse preprocessing/postprocessing
- batch host calls
- use resources/handles rather than repeatedly transferring large tensors

The WIT design must account for this from the beginning.

A naïve:

```
list<float32>
```

API for every tensor operation may be convenient but could destroy performance
through repeated canonical ABI copying.

The tensor/resource design therefore deserves explicit benchmarking before
freezing the interface.

---

## 26. Key Architectural Rules

Implementation should preserve these rules:

1. Inference only at runtime. Training remains native.
2. TVM is a compiler dependency, not the WasmOS public runtime architecture.
3. Prefer AOT compilation.
4. Compile away as much runtime complexity as possible.
5. No Emscripten dependency in the target architecture.
6. No JavaScript dependency in generic model components.
7. Accelerators are explicit WasmOS capabilities.
8. WIT interfaces hide TVM implementation details.
9. Semantic APIs sit above raw tensor inference.
10. Preprocessing and postprocessing should be portable Wasm where practical.
11. FeatureCreature detects Wasm/runtime features; WasmOS discovers installed
    services such as accelerator providers.
12. Multiple precompiled model variants are preferable to runtime JIT
    compilation.
13. Model packages should eventually be signed, capability-constrained and
    auditable.
14. The build environment may be heavyweight and native. The deployed
    environment should not be.
15. Avoid tensor copies and host/guest crossings as first-class performance
    requirements.

---

## 27. Implementation Phases

### Phase 0 — Research and Reproduction

Reproduce `tvm-rt-wasm`.

Determine:

- current build status
- supported TVM versions
- upstream dependencies
- model artifact formats
- AOT support quality
- actual runtime size
- WASI behavior
- SIMD behavior
- WebGPU assumptions
- licensing implications
- maintenance status

Document the exact architecture.

### Phase 1 — CPU AOT Vertical Slice

Build:

```
ONNX
  ↓
TVM native
  ↓
AOT Wasm
  ↓
minimal runtime
  ↓
Wasmtime
```

No Emscripten.

No Component Model requirement yet if that slows down the first proof.

Prove correctness and benchmark.

This is the first hard gate.

### Phase 2 — Runtime Extraction

Extract the minimum required TVM runtime/executor implementation.

Remove unnecessary:

- VM machinery
- dynamic functionality
- unsupported devices
- compiler dependencies
- platform assumptions

Produce a clean reusable Wasm runtime library/component.

### Phase 3 — Wasm Component Integration

Define:

- tensor representation
- model resource
- inference interface
- error model
- lifecycle
- capability requirements

Componentize the CPU implementation.

Integrate with WasmCM.

### Phase 4 — WasmOS Integration

Integrate with:

- init
- service discovery
- component orchestration
- FeatureCreature
- logging
- audit
- model registry
- introspection

Allow WasmOS applications to load and invoke models without TVM knowledge.

### Phase 5 — CPU Optimization

Add:

- SIMD
- relaxed SIMD where useful
- threads where beneficial
- multiple target variants
- capability-driven artifact selection
- autotuning (MetaSchedule) — this is where TVM's performance win
  lives. Landed for Inflect nano/micro as an opt-in `--tune` flag on
  `crates/inflect-tvm-kernel/scripts/tvm_compile.py`; see
  [`docs/milestone-9-completion.md`](../docs/milestone-9-completion.md)
  §5 followup #4 for the full trail. The load-bearing dial turned
  out to be `--trials-per-task`, not the global `--trials` cap:
  MetaSchedule's task batching concentrates a bare `--trials` budget
  on 5 of ~115 tasks and leaves the perf-critical `fused_conv1d*`
  decoder schedules entirely on the DLight fallback. Setting
  `--tune --trials 5000 --trials-per-task 16` forces every extracted
  task to be visited with at least a handful of candidates. Result on
  a 12-core Apple Silicon host: nano decoder ~0.96 s steady-state vs.
  44.5 s untuned — a **46× decoder speedup** vs. untuned and 8.6×
  vs. the original 200-trial baseline, bringing TVM within an order of
  magnitude of ORT's 0.26 s. That explains the earlier extended-tune
  probe's flat ~1× reading (68 of 73 decoder tasks unvisited); the
  probe's `PYTHONNOUSERSITE=1` workaround for the `tvm_ffi` / torch
  OMP-init crash and the TVM-0.25 quirks are captured in the same
  followup for future readers.

Benchmark against native inference.

### Phase 6 — WebGPU

Replace the Emscripten WebGPU implementation with a WIT accelerator service.

Support:

```
browser → navigator.gpu
native → WebGPU/wgpu implementation
```

Keep the model-facing interface unchanged.

### Phase 7 — Semantic AI Components

Build reusable components providing operations such as:

```
classify
detect
locate
embed
transcribe
segment
```

Package preprocessing/model/postprocessing together.

This is where the system becomes substantially more useful than simply exposing
another generic inference engine.

### Phase 8 — Packaging and Security

Implement:

- model manifests
- signatures
- provenance
- CAS/artifact integration
- Citadel policies
- FortuneCookie grants
- audit logging
- resource limits
- model registry/distribution

---

## 28. Immediate Engineering Tasks

Start with the following workstreams in parallel:

### A. Reproduce tvm-rt-wasm

Build the WASI CPU configuration and run its existing examples.

### B. Trace the AOT path

Identify exactly:

```
TVM output
   ↓
artifact format
   ↓
loader
   ↓
AOT executor
   ↓
generated model functions
```

Document every required runtime symbol.

### C. Produce our own model

Take a small ONNX model and compile it through current upstream TVM into a
Wasm-compatible AOT artifact.

Determine whether `tvm-rt-wasm` can consume it unchanged.

### D. Measure runtime minimum

Strip everything except CPU + AOT.

Determine:

- binary size
- imported functions
- libc requirements
- WASI requirements
- memory requirements

### E. Design tensor ownership experiment

Prototype at least two WIT representations:

1. value/list-based tensor transfer
2. resource/buffer-based tensor ownership

Benchmark boundary overhead before standardizing the API.

### F. Map WebGPU dependencies

Inventory every Emscripten-specific operation in the current WebGPU
implementation and map each one to a proposed WIT host operation.

Do not implement WebGPU until the CPU vertical slice works.

---

## 29. Success Criteria

The initial project is successful when Tegmentum can demonstrate:

```
model authored/trained externally
            │
            ▼
     native build command
            │
            ▼
 optimized WasmOS package
            │
            ▼
      copied/deployed
            │
            ▼
          WasmOS
            │
            ▼
 semantic inference API
            │
            ▼
       correct result
```

with:

- no Python at deployment
- no PyTorch at deployment
- no TensorFlow at deployment
- no ONNX Runtime requirement
- no TVM compiler at deployment
- no Emscripten
- no mandatory JavaScript
- no runtime JIT requirement
- small runtime footprint
- competitive inference performance
- explicit capability boundaries
- browser/native portability

---

## 30. Strategic Direction

This should be treated as a core WasmOS capability.

WasmOS needs a credible AI inference story, but Tegmentum does not need to build
another ML framework or inference compiler.

TVM appears to provide the missing compiler layer.

The strategic decomposition is:

```
       MODEL ECOSYSTEM
             │
             ▼
        interchange
             │
             ▼
      TVM compilation
             │
             ▼
     Tegmentum packaging
             │
═════════════╪═════════════
             ▼
           WasmOS
             │
             ▼
     inference capability
             │
             ▼
     semantic AI services
```

This aligns with a recurring Tegmentum architectural principle:

> Use sophisticated tooling at build time to produce simple, constrained runtime
> artifacts.

The immediate objective is therefore **not** "port TVM to WasmOS."

It is:

> Use TVM to compile high-performance inference workloads into artifacts that no
> longer require TVM as a platform.

`tvm-rt-wasm` demonstrates that this boundary is viable and provides potentially
valuable implementation code. Tegmentum should use it to accelerate the effort
while replacing its Emscripten/browser architecture with WasmOS-native Component
Model and capability interfaces.

The first implementation milestone should remain extremely concrete:

> Compile one real model with native TVM, execute it as AOT WebAssembly under
> Wasmtime using only a minimal TVM-compatible runtime, and reproduce the native
> model's inference result without Python, PyTorch, ONNX Runtime, Emscripten, or
> JavaScript.

Everything else should build outward from that proof.
