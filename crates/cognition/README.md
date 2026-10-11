# `cognition` — the verb-surface crate

SQL-like API for using AI models.  The caller states intent;
the framework routes to whichever engine is plugged in.

```rust
use cognition::{classify, detect, embed, generate, transcribe, track_hands};
```

## Six verbs

| Verb                | Mode           | Family | Trait                     |
|:--------------------|:---------------|:-------|:--------------------------|
| `classify(image)`   | request/resp   | Vision | `ImageClassifier`         |
| `detect(image)`     | request/resp   | Vision | `ObjectDetector`          |
| `embed(text)`       | request/resp   | Text   | `Embedder`                |
| `generate(prompt)`  | session        | Text   | `cognition_llm::Cognition` |
| `transcribe(audio)` | request/resp   | Audio  | `cognition_audio::SpeechRecognizer` |
| `track_hands(stream)` | stream       | Vision | `HandTracker`             |

Every verb takes an `Arc<dyn <Trait>>` at `.backend(...)` /
`.recognizer(...)` / `.runtime(...)`.  The trait shape is
the substrate seam: swap the backend, nothing above the
verb surface changes.

## Runnable examples

`examples/README.md` walks the full verb / backend matrix.
Highlights of the real-inference examples:

```text
transcribe_whisper_cpp.rs     whisper.cpp GGUF
transcribe_whisper_ort.rs     ORT-Whisper ONNX
detect_wasmos_linked.rs       wasmos-linked YOLO
embed_wasmos_linked.rs        wasmos-linked e5 / nomic / gliner
classify_vit_ort.rs           ORT-backed ViT
generate_mock.rs              in-process MockEngine
generate_openrouter.rs        OpenRouter's HTTP endpoint
openai_style_handler.rs       OpenAI-shape HTTP over generate()
```

Two verbs (`transcribe` + `generate`) already ship with
sibling examples that demonstrate the substrate model
concretely — same verb, same trait, different engine —
byte-identical caller code above the verb surface.

## Substrate framing

Cognition is an execution substrate for computational
models in the same way WasmOS is an execution substrate
for wasm components.  Design test:

> If adding a new runtime engine requires application-level
> changes, the abstraction has leaked.

That standard held across every wire-up example landed so
far — new backends land as new `impl Trait` sites, never as
verb-surface changes.

## Related crates

- `cognition-vision` — `Image`, `Detection`, `Landmark`,
  `Classification` records; the vision verbs' payload types.
- `cognition-audio` — `Audio`, `SpeechRecognizer`,
  `SpeechSynthesizer`; the audio verbs' payload + trait.
- `cognition-text-types` — `Text`, `Embedding`, chat
  `Message` records.
- `cognition-llm` — the LLM runtime SPI + `Cognition`
  facade `generate()` delegates through.
- `cognition-openai-server` — OpenAI-compat HTTP server
  built on top of `cognition::generate()`; can also host
  wasmos-composed guests via `--features composed-guest`.

## Not in scope

- Model resolution beyond what the `ModelResolver` trait
  covers.  Downstream consumers (LLM Runtime, wasmos-host,
  browser) plug their own resolver via the trait.
- Backend implementations themselves.  Each verb's real
  backends live in dedicated crates (`cognition-whisper-cpp`,
  `detect-component-wasmos-linked`, `cognition-vit-runner`,
  `cognition-openrouter-adapter`, etc.); this crate holds
  the traits + verb builders + examples wiring them
  together.

## Roadmap

See `docs/framework-roadmap.md` for the fuller context and
the current-state map.  This crate is Track A.
