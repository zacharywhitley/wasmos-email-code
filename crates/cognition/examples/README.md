# `cognition` examples

Every example demonstrates one **verb** — the top-level API
callers use — wired to a specific **backend**.  The
verb/backend split is the substrate: swapping the backend
never changes caller code above the verb surface.

## Verb / backend matrix

| Verb          | Backend the example wires in                              | Example                          |
|:--------------|:----------------------------------------------------------|:---------------------------------|
| `generate()`  | `MockEngine` (via `cognition_llm::Cognition`)             | `generate_mock.rs`                |
| `generate()`  | **OpenRouter** via `cognition-openrouter-adapter`         | `generate_openrouter.rs`          |
| `generate()`  | **llama.cpp** via `cognition-ggml-adapter` (feature-gated) | `generate_llama_cpp.rs`           |
| `generate()`  | OpenAI-shape HTTP handler on top of `cognition::generate()` | `openai_style_handler.rs`         |
| `transcribe()`| Stub `SpeechRecognizer`                                    | `transcribe_stub.rs`              |
| `transcribe()`| **whisper.cpp** via `cognition-whisper-cpp` (feature-gated) | `transcribe_whisper_cpp.rs`       |
| `transcribe()`| **ORT-backed Whisper** via `cognition-whisper-ort`         | `transcribe_whisper_ort.rs`       |
| `detect()`    | **wasmos-linked YOLO** via `detect-component-wasmos-linked` | `detect_wasmos_linked.rs`         |
| `embed()`     | **wasmos-linked e5/nomic/gliner** via `embed-component-wasmos-linked` | `embed_wasmos_linked.rs`  |
| `classify()`  | **ORT-backed ViT** via `cognition-vit-runner`             | `classify_vit_ort.rs`             |
| `track_hands()` | Framework-plumbing demo (six pure-Rust runtime stages + two stub ML stages) | `hand_tracker_via_typed_plan.rs` |
| `track_hands()` | Concrete driver (composed guests + MediaPipe TFLite via wasi-nn LiteRT) | `hand_tracker_concrete.rs` |
| —             | Resolver composition (Composite / Map / LocalPath)         | `resolvers_compose.rs`            |

## The wire-up pattern

Every real-backend example follows the same shape:

1. **The verb** takes an `Arc<dyn Backend>` — `SpeechRecognizer`,
   `ObjectDetector`, `Embedder`, `ImageClassifier`, `HandTracker`,
   or `Arc<cognition_llm::Cognition>` for `generate()`.
2. **The example defines an inline adapter struct** that
   impls the verb's trait against an existing lib-shaped
   host crate's public API — one of:
     - A native Rust trait impl (e.g.
       `cognition_whisper_cpp::WhisperRecognizer`).
     - A convenience `run_<verb>(req) → Result<Response>`
       (e.g. `detect_component_wasmos_linked::run_detect`,
       `embed_component_wasmos_linked::run_embed`).
     - A `Runner::<verb>(...)` handle (e.g.
       `cognition_vit_runner::Runner::classify`).
3. **The example CLI drives the verb** with the adapter as
   the `.backend(...)` / `.recognizer(...)` argument,
   parses `--component-wasm`, `--model-dir`, and
   verb-specific flags off argv, and prints the result.

The adapter never touches wasmtime directly — the host
crate wraps `wasmos_runtime_api::Runtime` internally, so
this crate's examples remain framework-native.

## Running the examples

Every example takes `--help` for a full option list.
Examples that use in-tree stubs (`generate_mock`,
`transcribe_stub`, `openai_style_handler`,
`resolvers_compose`, `hand_tracker_via_typed_plan`) run
with no external files:

    cargo run --example generate_mock -p cognition
    cargo run --example transcribe_stub -p cognition
    cargo run --example resolvers_compose -p cognition

Examples that drive real backends need the corresponding
model + composed .wasm artifacts staged.  Each example's
top-of-file docstring names the exact prerequisites.
Representative invocations:

    # transcribe via whisper.cpp
    cargo run --example transcribe_whisper_cpp -p cognition \
      --features cognition-whisper-cpp/whisper-cpp --release -- \
      --model /path/to/ggml-tiny.en.bin \
      --wav   /path/to/audio.wav

    # transcribe via ORT-backed Whisper (same verb, different engine)
    cargo run --example transcribe_whisper_ort -p cognition --release -- \
      --model-dir /path/to/whisper-tiny.en-onnx \
      --wav       /path/to/audio.wav

    # generate via OpenRouter (real chat completion)
    OPENROUTER_API_KEY=sk-or-... \
      cargo run --example generate_openrouter -p cognition --release -- \
      --model  openai/gpt-4o-mini \
      --prompt "Say hello in one short sentence."

    # generate via llama.cpp (local GGUF inference; feature-gated)
    cargo run --example generate_llama_cpp -p cognition \
      --features generate-llama-cpp --release -- \
      --model  /path/to/model.gguf \
      --prompt "Say hello in one short sentence."

    # detect via wasmos-linked YOLO
    cargo run --example detect_wasmos_linked -p cognition --release -- \
      --component-wasm dist/detect.composed.wasm \
      --model-dir      cognition-models/yolov8n \
      --image          path/to/photo.jpg

    # embed via wasmos-linked e5
    cargo run --example embed_wasmos_linked -p cognition --release -- \
      --component-wasm dist/embed.composed.wasm \
      --model-dir      cognition-models/e5-small \
      --text           "sentence to embed"

    # classify via ORT-backed ViT
    cargo run --example classify_vit_ort -p cognition --release -- \
      --component-wasm dist/image-classification.vit.wasm \
      --model-dir      cognition-models/vit-base-patch16-224 \
      --image          path/to/photo.jpg

## Adding another backend

The pattern generalizes to any new backend.  Steps to add
one, using ORT-backed whisper as a hypothetical:

1. Confirm the backend crate exposes a lib-shaped API —
   either a native trait impl, a `run_transcribe(req)`
   convenience, or a `Runner::transcribe(...)` handle.  If
   not, extract one first; that's the meaningful part of
   the wire-up work.
2. Add the backend crate as a dev-dep on the `cognition`
   crate (or move it to a proper dep if the caller ships
   with the backend baked in).
3. Copy one of the existing `_wasmos_linked` / `_whisper_cpp`
   / `_vit_ort` examples, rename the file to
   `<verb>_<backend>.rs`, swap the adapter struct's
   internals for the new backend's API, adjust CLI flags,
   and update the top-of-file docstring.
4. `cargo check --example <name> -p cognition` green ⇒
   ready to run against real artifacts.

## Multiple engines behind one verb

Two verbs already ship with sibling examples that
demonstrate the substrate model concretely:

- **`transcribe()`** — `transcribe_whisper_cpp.rs` (GGUF via
  C++ whisper.cpp) + `transcribe_whisper_ort.rs` (ONNX via
  ORT).
- **`generate()`** — three engines:
    * `generate_mock.rs` — in-process `MockEngine`.
    * `generate_openrouter.rs` — network-backed
      `OpenRouterEngine` calling
      `https://openrouter.ai/api/v1/chat/completions`.
    * `generate_llama_cpp.rs` — local `GgmlEngine<LlamaCppBackend>`
      GGUF inference (feature-gated on
      `generate-llama-cpp`).

In each pair the setup block differs — different engine
type, different constructor — but the verb-surface line
(`.recognizer(Arc::new(...))` / `.runtime(runtime)`) and
everything after it is byte-identical.  Diff the sibling
files to see how thin the adapter layer is.

The same shape holds when a third or fourth engine lands
(Apple MLX for whisper; llama-cpp / TVM-LLM / a local
Anthropic API bridge for generate) — one more sibling
example, no change to the verb surface or caller code.

## Substrate framing

These examples are the concrete demonstration of the
architectural rule:

> **If adding a new runtime engine requires application-
> level changes, Cognition's abstraction has leaked.**

Callers on the verb surface see one trait per verb.  New
backends land as new adapters; new adapters compose behind
the trait; the substrate's job is to make the choice of
adapter invisible above the verb surface.  See
`docs/framework-roadmap.md` for the fuller framing.
