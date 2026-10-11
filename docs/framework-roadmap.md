# Cognition Component Pipeline Framework — Roadmap

**Status: v4.14 (2026-09-18).** All open decisions answered.
Every sub-track of Roadmap v4 has shipped concrete
substrate; v4.7 records the final wac → wasmos-compose sweep
of `scripts/*.sh` (task #1164 close-out); v4.8 lands
`stream: true` on the composed-guest route as an OpenAI-shaped
SSE surface; v4.9 attempted a multi-turn WIT extension and
discovered a wasmos-compose outer-instance emit bug; v4.10
fixes that bug upstream (`wasmos-compose` b8379f41) and lands
multi-turn history end-to-end; v4.11 grows the WIT with a
`stream-generation` resource and routes `stream: true`
through it; v4.12 fixes the other slice-2b bug upstream
(`wasmos-compose` 189169b9 — analyze/emit cascade-drop sync)
that had blocked `openai-remote-llm-runtime-component`; v4.13
wires wasi:http on the composed-guest host + adds a
`ComposedGuestHost::with_env` builder so the openai-remote
satisfier drives real HTTP calls end-to-end (integration test
`openai_remote_composed_guest_hits_wasi_http_endpoint` proves
the full path against an in-process mock endpoint); v4.14 grows
the WIT with `chat-tool-call` + a `tool-call` variant on
`chat-event`, threads tool calls through the adapter + host +
handler, and lands agentic tool-use as an OpenAI-shape
`message.tool_calls[]` on the composed-guest chat route
(`tool_calls_flow_through_composed_guest` covers it).  Session
2026-09-17 delivery log:

- **Track A** (verb surface): fully shipped **and every
  unblocked verb has a real-backend wire-up example.**  Six
  verbs (classify, detect, embed, generate, transcribe,
  track_hands), NINE examples, three default resolver impls,
  `CognitionError` + `ChatSession` + `LandmarkStream` +
  trait-shaped backend seams.  Real-backend examples:
    * `transcribe_whisper_cpp.rs` (541b854) — whisper.cpp
      native trait impl.
    * `detect_wasmos_linked.rs` (795f7e3) —
      `detect-component-wasmos-linked::run_detect` driving
      the composed YOLO stack via
      `wasmos_runtime_api::Runtime`.
    * `embed_wasmos_linked.rs` (627f39e) —
      `embed-component-wasmos-linked::run_embed` for the
      e5 / nomic / gliner satisfier family.
    * `classify_vit_ort.rs` (1ee9f72) —
      `cognition-vit-runner::Runner::classify` wrapping the
      ORT-backed ViT guest.
    * `generate_mock.rs`, `openai_style_handler.rs`,
      `serve-composed-guest` (in cognition-openai-server) —
      generate() wire-ups.
    * `hand_tracker_via_typed_plan.rs` — track_hands()
      framework-plumbing demo (six pure-Rust §18 stages via
      `cognition-hand-landmark-runtime` + two stub ML stages),
      no external deps.
    * `hand_tracker_concrete.rs` (6e858cd) — sibling that
      swaps the two stubs for `cognition-hand-landmark-runner`'s
      `PalmDetectComposedHost` + `LandmarksModelComposedHost`,
      driving the composed §18 guests against MediaPipe TFLite
      weights via wasi-nn LiteRT.  Structural sibling of
      `ComposedGuestHost` on the LLM side; plumbing verified
      end-to-end by `crates/cognition-hand-landmark-runner/tests/host_plumbing.rs`
      (7211fd6).  **B.3 hand-tracker LIVE 2026-09-22** — after
      the wasi:filesystem short-read + input-tensor-name fixes
      in palm-detect-component + landmarks-model-component,
      `hand_tracker_concrete.rs` produces 21 landmarks/frame
      against real MediaPipe fixtures.  See
      `crates/cognition-hand-landmark-runner/docs/CUSTOM-OPS.md`
      for the full diagnosis + resolution trail (short-read
      truncation, not custom ops as the earlier version of
      this doc claimed).
  The pattern is uniform across every lane: any backend
  crate exposing a typed Rust API — native trait impl,
  `run_<verb>(req) → Result<Response>`, or a
  `Runner::<verb>(...)` shape — gets a thin ~200-line
  adapter file threaded through the verb.
- **Track B.0** (PipelineGraph → TypedPlan sweep): **COMPLETE.**
  PipelineGraph + Node + Edge + every legacy shim (`compile`,
  `compile_with_chains`, `validate`, `auto_accept_chains`,
  `expand_chains`) deleted; every foundation-layer entry
  point is TypedPlan-only.  Validator, compiler, plan
  derivation, canonical encoder, replay, and every demo
  builder migrated.
- **Track B.1** (`drive_to_completion`): initial slice shipped.
- **Track B.2** (`cognition pipeline run` CLI): pre-existing
  in xet-wasm; documented.
- **Track B.3** (hand-landmark E2E): **LIVE 2026-09-22.**
  Concrete driver crate `cognition-hand-landmark-runner`
  shipped (6e858cd) — `PalmDetectComposedHost` +
  `LandmarksModelComposedHost` sibling of the LLM-side
  `ComposedGuestHost`.  Sibling example
  `hand_tracker_concrete.rs` drives it; plumbing coverage
  in `tests/host_plumbing.rs` verifies the full linker +
  wasmtime + wasi:filesystem stack without weights (7211fd6).
  Wsvm-clang PATH-leak workaround canonicalized via
  `scripts/native-build.sh` (e2c4136).  End-to-end run
  against real MediaPipe fixtures produces 21 landmarks/frame
  after two byte-handling fixes in palm-detect-component +
  landmarks-model-component (short-read loop + INPUT_NAME
  "input_1").  See
  `crates/cognition-hand-landmark-runner/docs/CUSTOM-OPS.md`
  for diagnosis + resolution.  Prior claim about custom ops
  was wrong — current MediaPipe models use builtin ops only.
- **Track B.4** (VelaFlow xyflow emit): shipped.
  `TypedPlan::to_xyflow_json()` renders through the existing
  `web/src/PipelineGraphPanel.jsx` viewer unchanged.
- **Track C.1** (`template_matching_desktop`): shape shipped
  as `cognition-template-matching-demo`.
- **Track C.2** (broader MediaPipe corpus): pattern
  established.  Second pilot shipped as
  `cognition-face-detection-demo` (`face_detection_desktop_live`).
- **Track D.1** (LLM Runtime alignment): confirmed by
  construction; no cognition-llm changes required.
- **Track D.2** (downstream migrations): first tier landed.
  `openai_style_handler.rs` reference + `cognition-chat-cli`
  reference-downstream + `cognition-openai-server` fully
  flipped (legacy `handle_chat_completions` retired,
  `/v1/chat/completions` drives `cognition::generate()`
  exclusively — buffered + SSE + tool-calls).
- **Track D.3** (LLM-engine WIT slot substrate): live end-
  to-end **with real local inference**.  Four runtime
  satisfiers exist for `tegmentum:cognition-llm-engine@0.1.0`:
    * **mock** — pure-wasm echo.
    * **scripted** — pure-wasm fixed-response.
    * **openai-remote** — wasi:http; composition unblocked
      2026-09-18 by wasmos-compose 189169b9 (the slice-2b
      cascade-drop sync fix), and the host-side wasi:http
      linker + env-var wire-up landed same day (1988eb0).
      Full path proven end-to-end by
      `openai_remote_composed_guest_hits_wasi_http_endpoint`:
      composed guest → wasi:http → in-process mock endpoint
      → response → chat completion body.
    * **llama-cpp** — imports `host:llama-runtime@0.1.0`,
      backed by `cognition_llama_runtime_host` +
      `cognition-ggml-adapter::LlamaCppBackend`.  Composes
      cleanly; hosts end-to-end when the openai-server is
      built with `--features composed-guest-llama-runtime`
      + `serve-composed-guest --model-dir <gguf-dir>`.

  Consumer bridge (`text-generation-llm-adapter`), compose
  harness (`text-generation-runner::compose_llm_stack` via
  `wasmos_compose::compose`), and host layer
  (`ComposedGuestHost` via `wasmos_runtime`, with
  `HostState::new_with_llama_model_dir` for the GGUF
  preopen) all ship;
  `cognition-openai-server::serve-composed-guest` runs the
  full path against `curl` — mock, scripted, or llama-cpp.
  The openai-remote satisfier lights up when the wasmos-
  compose slice-2b upstream fix lands.

- **Track scripts** (wac → wasmos-compose migration close-out
  for the Cognition-as-execution-substrate framing —
  `feedback_composition_uses_wasmos.md` in ~/.claude memory):
  every live `wac plug` / `wac compose` invocation in
  `scripts/*.sh` retired.  Three concrete slices:
    * `scripts/plan-composition/wasi-stack/` + new
      `plan_compose_wasi_stack` helper — migrated the
      cross-wired wasi-shim aggregation (io feeds
      cli/filesystem, clocks feeds filesystem) into
      cognitionc plan + submit-plan, retiring
      `scripts/wasi-stack.wac`.  Two callers migrated.
    * `scripts/lib/plan-compose.sh` — dropped the silent
      `wac plug` + `wac compose` fallback cascade that
      used to fire when cognitionc submit-plan returned
      non-zero or produced an artifact that failed
      `wasm-tools validate`.  Replaced with a hard fail
      that names the two known upstream bug classes
      (wasmos-compose's topological-ordering gap for
      nested-provider bindings; wac-graph's
      inner-use-transitive lift for browser:webgpu/gpu
      use'ing types).  Migration now surfaces broken rows
      as loud composition failures that drive upstream
      fixes.
    * Three native-plan image-classify recipes
      (`compose-image-classify-{executorch,litert,ort}-native-plan.sh`)
      — routed through `plan_compose_pair`.  Each was
      previously a documented "plan-v1 emit bug
      workaround" that composed via `wac compose`; the
      hard-fail helper now catches those cases
      loudly.  Also cleaned up wac-labelled diagram
      arrows + hint text in
      `compose-wasi-nn-tvm-mobilenet.sh`.

  After this track: zero live wac invocations in
  `scripts/*.sh`.  ~30 scripts retain wac plug/compose
  references in comments describing historical shape or
  what a script *replaced* — those are honest historical
  context, low-priority cleanup.

See §9 "actual delivery order" for the complete as-shipped
log with commit trails.

## 1. North star

> Make using AI models in WasmOS as easy for the developer as
> possible.  The developer states intent — "classify this
> image with a vit-base model" — and gets an outcome — a
> `classification-list`.  Machinery in between (component
> discovery, preprocessing chains, capability grants,
> pipeline compilation, runtime setup, adapter selection) is
> hidden.
>
> **SQL-like** — the developer describes WHAT they want; the
> framework's compat engine + adapter registry + component
> registry act as the query planner and figure out HOW.

## 2. Target surface

```rust
use cognition::{classify, detect, embed, generate, transcribe, track_hands};

// Request/response
let hits = classify()
    .image(img)
    .model("vit-base")
    .top_k(5)
    .run().await?;

let dets = detect()
    .image(img)
    .model("blaze-face")
    .run().await?;

let emb = embed()
    .text(text)
    .model("e5-small")
    .run().await?;

let trs = transcribe()
    .audio(audio)
    .model("whisper-tiny")
    .run().await?;

// Session (chat)
let mut chat = generate()
    .model("llama-8b")
    .system("You are helpful.")
    .session().await?;
let r1 = chat.user("Hello").await?;
let r2 = chat.user("And then?").await?;

// Streaming
let mut hands = track_hands()
    .images(camera_stream)
    .run().await?;
while let Some(landmarks) = hands.next().await { … }
```

**MVP verb set** — six verbs, every §17 task family, every
§22 execution mode.  Framework MUST support all six
end-to-end before the surface is "real":

| Verb | Mode | Family | §17 interface |
|:-----|:-----|:-------|:--------------|
| `classify(image, model)` | Request/response | Vision | `cognition:vision/classify` |
| `detect(image, model)` | Request/response | Vision | `cognition:vision/detect` |
| `embed(text, model)` | Request/response | Text | `cognition:text/embed` |
| `generate(prompt, model)` | Session | Text | `cognition:text/generate` |
| `transcribe(audio, model)` | Request/response | Audio | `cognition:audio/transcribe` |
| `track_hands(image_stream)` | Stream | Vision | composed (detect + landmarks) |

## 3. Architecture decisions

Pinned by the strawman-review pass (2026-09-17):

1. **Surface crate.** Bare `cognition` crate at
   `crates/cognition/`.  Owns the six verbs, ModelResolver
   defaults, the `CognitionError` type, the ChatSession
   handle.  No re-export shim.
2. **API shape.** Builder-per-verb: `cognition::classify()
   -> ClassifyBuilder`; `.image(x).model(y).top_k(5).run()`
   returns a Future.  Options compose cleanly across verbs
   without argument-list explosion.
3. **Model resolution.** Pluggable `ModelResolver` trait.
   Framework ships default impls for HuggingFace-first
   convention + in-tree curated registry; downstream
   consumers (LLM Runtime, wasmos-host, browser) plug their
   own via the trait.  `.model("vit-base")` works
   out-of-the-box.
4. **Existing runtimes.** Verbs DELEGATE to existing
   production code (all delegation targets confirmed
   present in-tree):
   - `classify()` → wasi-nn image-classify lanes.
   - `detect()` → `detect-component-wasmos-linked`
     (composed wasm via wasmos-runtime-api).
   - `embed()` → existing embedding pipeline (e5 / nomic
     / gliner routes).
   - `generate()` → `cognition-llm` LlmEngine (Phase 1
     chat + KV cache + streaming already live).
   - `transcribe()` → `cognition-audio::SpeechRecognizer`
     trait (`cognition-whisper-cpp` or `-ort` impls,
     picked by ModelResolver).
   - `track_hands()` → composes via TypedPlan internally
     (dogfoods the foundation stack; depends on B.0-B.3).
5. **Streaming shape.** `.run()` returns `impl Stream<Item
   = T>` for stream verbs.  Session verbs return a Session
   handle: `.session().await?` → `s.user(...).await?`.
   Framework commits to `tokio` for the async runtime.
6. **Foundation status.** The 21 in-tree foundation crates
   built for graph-mode pipelines advance IN PARALLEL with
   the verb surface (Track B below).  Verbs don't need them
   to complete; VelaFlow + MediaPipe port do.
7. **Delivery order.** Full sweep — all six verbs land
   simultaneously.  Uniform quality; framework can't ship
   the surface as "real" with any verb stubbed.
8. **Composition model.**  ONE underlying data model,
   split across the §60 ownership boundary:

   - **`wasmos_compose::Plan`** (unchanged) is the
     composition source-of-truth.  Owns component specs +
     bindings + policy + linkage.  Consumed by
     wasmos-compose to produce the sealed composite wasm
     binary.
   - **`cognition::TypedPlan`** wraps a `Plan` with typed
     metadata side-tables:

     ```rust
     pub struct TypedPlan {
         plan: wasmos_compose::Plan,           // composition source
         types: HashMap<BindingRef, TypeTag>,  // per-edge WIT identity
         lifecycles: HashMap<ComponentId, NodeLifecycle>,
         hints: HashMap<ComponentId, ExecutionHint>,
         modes: HashMap<BindingRef, EdgeMode>,
         queues: HashMap<BindingRef, QueueConfig>,
         execution_mode: ExecutionMode,
         trust_floor: TrustTier,
         node_determinism: HashMap<ComponentId, Determinism>,
     }
     ```

     `TypedPlan` IS a `Plan` plus attributes — not a
     parallel record.  Cognition consumes `TypedPlan`
     everywhere; the composer sees only `.plan`.

   - **`PipelineGraph` retired.**  As of commit 362aa7f,
     `PipelineGraph` + `Node` + `Edge` + every legacy shim
     (`compile`, `compile_with_chains`, `validate`,
     `auto_accept_chains`, `expand_chains`) are deleted;
     every crate that constructs / validates / compiles /
     drives a pipeline now speaks TypedPlan directly.  Zero
     wasmos changes.

## 4. Contract

The framework promises, in order of hardness:

1. **Intent-level correctness.** A verb call with valid
   input returns the type the verb's signature declares, or
   a `CognitionError`.  No silent stubs, no partial
   pipelines.
2. **Machinery invisible by default.** The developer never
   sees a `TypeTag`, `AdapterPath`, `TypedPlan`, `Lockfile`,
   or `ExecutionPlan` unless they explicitly drop to graph
   mode.
3. **Content-addressed identity for reproducibility.**
   Everything under the hood (Lockfile, PipelineIdentity)
   remains available for callers who need it — CI,
   observability, resolver caches.
4. **Runtime independence.** The framework consumes
   `wasmos-runtime-api`, never wasmtime directly.  Every
   existing runtime lane the verbs delegate to is already
   wasmos-conforming.
5. **Substitutability.** Any implementation of a task
   interface that passes its conformance suite is safely
   substitutable.

Non-promises:

- Pipeline performance targets.
- Cross-runtime portable serialized artifacts.
- Non-Wasm-Component pipelines.

## 5. Tracks

Work happens across four parallel tracks.  Track A is the
critical path for the north star; Tracks B–D unblock
downstream consumers.

### Track A — Verb surface (critical path)

**Phase 2 exit criterion:** all six verbs work end-to-end in
`cognition` crate, tested with real models.

Sub-tracks (parallelizable within):

- **A.1** *(shipped, 70a2cce)* — Skeleton crate + bare
  `cognition` namespace at `crates/cognition/`.  Six verb
  builder shells, `CognitionError` enum, `ChatSession` handle,
  `LandmarkStream` alias, `ModelResolver` trait +
  `AlwaysMissingResolver` default.  Every `.run()` /
  `.session()` validates its required fields, then returns
  `CognitionError::NotImplemented` naming its A.2.x sub-track.
  30 tests + doctests green.  Curated + HF-first
  `ModelResolver` impls land in A.4.
- **A.2** — Per-verb delegations:
  - A.2.1 *(shipped)* `classify()` → caller-supplied
    `ImageClassifier` (sync) / `AsyncImageClassifier` (async).
    The in-tree wasi-nn image-classify lanes are wasm-component
    -hosted rather than native Rust, so `cognition` defines its
    own trait pair — same shape as embed.  Callers plug either
    a wasmtime host that drives `wasi-nn-image-classify-smoke`
    or a native inference library.  `.top_k(...)` +
    `.score_threshold(...)` flow to the backend.
  - A.2.2 *(shipped)* `detect()` → caller-supplied
    `ObjectDetector` / `AsyncObjectDetector`.  Same shape as
    classify; in-tree `detect-component-wasmos-linked` is
    wasm-hosted, so the caller supplies the driver.
    `.score_threshold(...)` + `.max_detections(...)` flow to
    the backend.
  - A.2.3 *(shipped)* `embed()` → caller-supplied `Embedder`
    trait (sync) or `AsyncEmbedder` (async).  The in-tree
    embedding lanes today are wasm-component-hosted rather
    than native Rust, so cognition defines its own trait pair
    here — same delegation shape as generate/transcribe.
    Callers wrap their chosen lane (wasmtime host / native
    library / cloud service) in one impl.  Sync path
    dispatched via `tokio::task::spawn_blocking`; async path
    awaited directly.  Six tests cover missing fields, sync
    round-trip, `.normalize(false)` flag, async round-trip,
    and backend error propagation.
  - A.2.4 *(shipped)* `generate()` → cognition-llm LlmEngine.
    Caller supplies `Arc<cognition_llm::Cognition>` via
    `.runtime(...)`.  Sync engine SPI dispatched via
    `tokio::task::spawn_blocking`.  `ChatSession` accumulates
    per-turn `Message` history for multi-turn chat.  Multi-turn
    + max-tokens + missing-field tests green against
    `MockEngine`.  Streaming variant (`.user_stream()`) is a
    follow-on.
  - A.2.5 *(shipped)* `transcribe()` → cognition-audio
    `SpeechRecognizer`.  Caller supplies
    `Arc<dyn SpeechRecognizer>` via `.recognizer(...)`.  Accepts
    either decoded `Audio` PCM (WAV-encoded internally via
    `cognition_audio::WavEncoder`) or already-encoded bytes via
    `.audio_bytes(...)`.  Sync recognizer dispatched via
    `tokio::task::spawn_blocking`.  Returns
    `cognition_audio_types::Transcript`.  Round-trip +
    audio-bytes + PCM-wraps-to-WAV tests green.
  - A.2.6 *(shipped)* `track_hands()` → caller-supplied
    `HandTracker` (async).  Backend takes a `Vec<Image>` frame
    batch + tracking params and returns a `LandmarkStream`
    (`Pin<Box<dyn Stream<Item = Result<LandmarkList, _>> + Send>>`).
    The `TypedPlan`-composed §18 palm-detect → landmark
    pipeline that satisfies this trait's *actual* runtime lands
    as roadmap Track B.3 (== spec §18); until then callers plug
    their own driver.  Five tests (missing backend / missing
    frames / missing model / streaming-frame-count / backend
    error → Custom) green against an inline mock tracker.
- **A.3** *(partial — 3 examples shipped)* — Per-verb
  integration tests + one end-to-end example per verb.
  Landed: `examples/generate_mock.rs` (multi-turn chat vs
  `MockEngine`), `examples/transcribe_stub.rs` (stub
  `SpeechRecognizer` echoing input metadata),
  `examples/resolvers_compose.rs` (Composite chain over
  Map + LocalPath + AlwaysMissing).  Remaining examples land
  as their verb's A.2.x wiring lands.
- **A.4** *(shipped)* — Default `ModelResolver` impls:
  `AlwaysMissingResolver` (test / placeholder),
  `MapResolver` (static `HashMap<name, ResolvedModel>` with
  `FromIterator`), `CompositeResolver` (fallback chain — first
  `Ok` wins, non-`ModelNotFound` short-circuits),
  `LocalPathResolver` (`<root>/<name>` on-disk lookup returning
  a `file://` URI).  Callers compose these to fit their
  environment (`Composite([Map::from_iter(curated), LocalPath::new("~/.cache/cognition")])`)
  or plug their own by implementing the trait.  HuggingFace-Hub
  resolver is a follow-on when the network-fetching lane
  lands.

### Track B — Foundation completion (parallel, downstream-unblocking)

**Purpose:** unblock VelaFlow + MediaPipe realization on a
TypedPlan-only foundation.

Sub-tracks:

- **B.0** *(complete, 362aa7f)* — `PipelineGraph` →
  `TypedPlan` workspace-sweep migration.  PipelineGraph +
  Node + Edge + every legacy shim (`compile`,
  `compile_with_chains`, `validate`, `auto_accept_chains`,
  `expand_chains`, `to_typed_plan`) deleted.  Validator,
  compiler, plan derivation, canonical encoder, replay,
  runtime, and every demo builder migrated to TypedPlan
  input.  Zero wasmos changes.
- **B.1** *(shipped, initial slice)* — §26 scheduler /
  `drive_to_completion` on top of `drive_node` in
  `cognition-pipeline-runtime`.  Topological rounds; each round
  invokes every source through a caller-supplied
  `source_supplier: FnMut(&str) -> Option<Vec<Value>>` and every
  non-source whose first input channel has a value queued.
  Terminates when every source has returned `None` and no
  non-source made progress in the round.  Returns a
  `CompletionReport { steps, rounds }`.  Two new tests
  (missing-export path, empty-supplier immediate termination)
  green.  Parallel dispatch across independent branches lands
  as an §26 follow-on.
- **B.2** *(shipped via xet-wasm)* — `cognition pipeline run`
  CLI verb.  Lives in `xet-wasm/crates/cognition-cli/src/main.rs`
  (`cmd_pipeline_run`).  Loads manifest → validates against
  `SpecRegistry::with_cognition_processors_and_llm` →
  synthesises impls → runs `run_pipeline_with_enforcement`
  driving each stage through the DispatcherRegistry with
  §56-§57 permission-chain enforcement.  Supports `--dry-run`,
  `--input`, and `--permissions <manifest.json>`.  Ties into the
  new §26 `drive_to_completion` from B.1 when the manifest
  compiles to a graph-mode plan; stage-mode continues through
  the stage dispatcher path.
- **B.3** *(LIVE end-to-end 2026-09-22)* —
  Hand-landmark reference pipeline runs against real MediaPipe
  fixtures and produces 21 landmarks/frame.  Six
  non-ML §18 stages ship as pure-Rust implementations in
  `cognition-hand-landmark-runtime` (nms, roi-extract,
  resize-normalize, landmarks-decode, coord-map, tracker) —
  31 tests green.  WIT interfaces for every stage live in
  `crates/cognition-vision/wit/hand-landmark-stages.wit`.
  Two examples wire the pipeline:
  `hand_tracker_via_typed_plan.rs` is the framework-plumbing
  demo (six pure-Rust stages + two stub ML stages,
  zero external deps); `hand_tracker_concrete.rs` is the
  real-inference sibling that drives the composed §18 ML
  guests through `cognition-hand-landmark-runner`'s
  `PalmDetectComposedHost` + `LandmarksModelComposedHost`
  (structural sibling of `ComposedGuestHost` on the LLM
  side).  Plumbing verified end-to-end by
  `crates/cognition-hand-landmark-runner/tests/host_plumbing.rs`
  (7211fd6); real inference verified 2026-09-22 by the fix
  detailed in
  `crates/cognition-hand-landmark-runner/docs/CUSTOM-OPS.md`.
  Two ~10-LOC bugs closed the "runtime barrier": the
  wasi:filesystem `read()` call in palm-detect-component +
  landmarks-model-component assumed one read returned the
  full file (short reads truncated the .tflite), and both
  INPUT_NAME constants were `"input"` when the actual model
  input tensors are named `"input_1"`.  Prior notes about
  MediaPipe custom ops rejecting were incorrect — the
  current MediaPipe `palm_detection_full.tflite` +
  `hand_landmark_full.tflite` fixtures use only builtin
  operators (verified via flatc inspection).  The
  framework-side prep for the third path is complete —
  sibling compose scripts
  `scripts/compose-hand-landmark-{palm-detect,landmarks-model}-{ort,executorch}-native.sh`
  produce clean 220-225 KB composed guests that resolve to
  `host:onnx-runtime` / `host:executorch-runtime` imports;
  they run to inference the moment MediaPipe → ONNX / .pte
  exports land at
  `cognition-models/hand-landmark/{palm-detect,landmarks-model}.{onnx,pte}`.  Concrete driver
  design + wire-through documented in
  `docs/b3-concrete-driver-design.md`.
- **B.4** *(spike landed)* — VelaFlow feasibility spike:
  render the resolver-built graph in xyflow.
  `TypedPlan::to_xyflow_json()` / `to_xyflow_value()` in
  `cognition-typed-plan::xyflow` emits the same
  `cognitionc-graph/xyflow/1.0` schema the existing
  `web/src/PipelineGraphPanel.jsx` viewer consumes.  Every
  binding gets an edge with its mode + optional queue + optional
  TypeTag stamped on the edge data — enough for the JS
  renderer's dagre pass + label logic to run unchanged.  Four
  tests verify schema tag, node structure, edge structure, and
  JSON round-trip.  Real end-to-end rendering against a
  running B.3 pipeline lands when B.3's concrete driver ships.

### Track C — MediaPipe realization

**Depends on Track B.**

- **C.1** *(shape shipped; concrete driver pending)* — One
  graph from the 21-corpus (`template_matching_desktop` at
  100% mapping) runs end-to-end via graph mode.  Shape landed
  in `cognition-template-matching-demo`
  (`build_template_matching_pipeline` / `_typed_plan`): 12
  nodes matching the MediaPipe pbtxt (source_frame,
  template_image, two GPU→CPU converters, two scalers, two
  feature extractors, feature matcher, annotation renderer,
  CPU→GPU converter, sink), 12 value-mode edges.  Renders
  through the B.4 xyflow emit unchanged.  Concrete driver
  (real wasm components + `drive_to_completion` wire-through)
  lands when the underlying MediaPipe component set exists.
- **C.2** *(second pilot landed)* — Broader corpus coverage
  as components are built.  Pattern established by C.1: one
  crate per pilot graph carrying the shape as a `TypedPlan`;
  concrete driver arrives when the wasm components do.
  Second pilot lives at `cognition-face-detection-demo`:
  `face_detection_desktop_live` shape (10 nodes, all
  §40-mapped, stream-mode with latest-only capacity-1 queues
  — the standard live-camera pattern).  Corpus expansion
  follows this pattern one crate at a time.

### Track D — LLM Runtime alignment

**Depends on Track A.2.4.**

- **D.1** *(shipped by construction)* — Confirm
  `cognition-llm` LlmEngine surface matches what
  `generate().session()` needs.  Confirmed by the working
  `crates/cognition/examples/generate_mock.rs` +
  `verbs::generate::tests::multi_turn_appends_history` /
  `single_turn_returns_mock_echo` / `max_tokens_caps_reply` —
  the whole `.runtime(cog).model(...).system(...).max_tokens(...)
  .temperature(...).seed(...).session().await?.user(...)` chain
  runs end-to-end against `MockEngine` without any change to
  cognition-llm.  The engine SPI is sync while the verb
  surface is async — bridged via `tokio::task::spawn_blocking`
  in the verb's `.session()` / `.user()` implementations.  No
  cognition-llm code changes needed.
- **D.2** *(complete; openai-server flipped to the verb path)*
  — LLM Runtime downstream projects migrate to
  `cognition::generate()`.  References shipped:
  1. `crates/cognition/examples/openai_style_handler.rs` — an
     OpenAI-style handler routing through
     `cognition::generate()`.
  2. `crates/cognition-chat-cli/` — barebones interactive
     chat CLI on top of the verb.
  3. `crates/cognition-openai-server/` —
     `/v1/chat/completions` now drives
     `handle_chat_completions_via_generate` exclusively.
     Callers wire an `Arc<cognition_llm::Cognition>` via
     [`ServerState::with_chat_runtime`]; when unset, `router()`
     omits the chat-completion route.  Buffered, streaming
     SSE, and tool-calls (both terminal `ToolCall` and
     fragment `ToolCallDelta`) all route through
     `ChatSession::user_events`.  The legacy
     `handle_chat_completions` handler and its chat-specific
     helpers (`convert_messages`, `InvalidMessage`,
     `generation_options`, `buffered_response`,
     `stream_response`, `tool_call_arguments_to_string`,
     `chunk_json*`, `template_error`) are deleted;
     `/v1/completions` continues to run through the legacy
     `run_generation` + `ChatTemplate` path.
- **D.3** *(LLM-engine WIT slot substrate — mostly live;
  first real-inference satisfier blocked upstream)* — the
  wasi:nn-equivalent slot for LLMs, made real end-to-end.
  The WIT surface at `wit/spec/llm-engine.wit`
  (`tegmentum:cognition-llm-engine@0.1.0`) has existed since
  Phase 0 of the LLM runtime spec but had no runtime
  satisfier components — every backend
  (ggml / tvm-llm / ort-llm / remote) was a Rust-trait plugin
  via `Cognition::from_registry(Arc<dyn LlmEngine>, resolver)`,
  not a wac-time compose-time one.  This D.3 slice fills the
  gap:

  - **Runtime satisfiers** — three wasm components that
    export `tegmentum:cognition-llm-engine/{llm-engine,types}@0.1.0`:
      * `crates/mock-llm-runtime-component/` — echoes the
        user's turn; pure-wasm, no host imports.  Reference
        satisfier for the WIT surface (analog of
        `cognition_llm::MockEngine`).
      * `crates/scripted-llm-runtime-component/` — emits a
        deterministic scripted response.  Different observable
        behavior from mock, same WIT slot — proves
        substitutability.
      * `crates/openai-remote-llm-runtime-component/` — full
        `wasi:http` port of `cognition_llm::OpenAiTransport`
        (serde_json request/response + wasi:http outgoing-
        handler dance).  Structurally valid via
        `wasm-tools validate`; **composition currently blocked**
        by a wasmos-compose slice-2b regression on the wasi:http
        type graph (documented at
        `crates/openai-remote-llm-runtime-component/COMPOSITION-STATUS.md`).
  - **Consumer bridge** — `crates/text-generation-llm-adapter/`
    imports the LLM-engine SPI and exports the capability-
    shaped `tegmentum:ai/text-generation`.  Analogue of
    `palm-detect-component` (imports `wasi:nn`, exports
    `cognition:vision/detect`) — one adapter, many
    swappable satisfiers.
  - **Compose harness** —
    `crates/text-generation-runner/src/lib.rs::compose_llm_stack`
    (via `wasmos_compose::compose`, sibling to
    `cognition-t5-runner`) + three compose bins
    (`compose-via-{mock,scripted,openai-remote}`).  Emits
    `dist/text-generation.via-<backend>.composed.wasm` per
    satisfier.
  - **Host layer** —
    `crates/text-generation-runner/src/host/mod.rs::ComposedGuestHost`
    hosts any composed guest under `wasmos_runtime` + wasmtime
    bindgen; per-call `Store` freshness, shared `Engine` +
    `Component` + `Linker`.
  - **Server integration** — a third routing path for
    `/v1/chat/completions` in `cognition-openai-server`
    (feature-gated `composed-guest`): when
    `ServerState::composed_guest` is set, chat completions
    route through the composed guest instead of through the
    Rust-native `chat_runtime` path.  Precedence: composed-
    guest > chat_runtime > no route.
  - **Runnable binary** —
    `cognition-openai-server::serve-composed-guest` starts the
    HTTP server bound to a composed guest.  `curl` against
    `/v1/chat/completions` returns the mock's echo (or the
    scripted variant's fixed response, or a real reply from
    a llama-cpp satisfier when one lands) with no code change
    above the SPI — only the composed .wasm swaps.
  - **Substitutability proof** — six integration tests in
    `crates/cognition-openai-server/tests/via_composed_guest.rs`
    verify (a) mock echoes user words, (b) scripted returns
    fixed text, (c) `stream: true` returns a legally-shaped
    OpenAI SSE response (opening role chunk, one delta per
    token piece, terminal finish_reason, `data: [DONE]`),
    (d) the composed guest surfaces on `/v1/models`, (e)
    `/health` reports the composed-guest wiring, and (f)
    a `[system, user, assistant, user]` multi-turn history
    arrives at the mock intact (the mock's `last_user_text`
    decoder echoes only the LAST user turn's words — the
    test proves structured messages arrived rather than
    being flattened).
    Multi-turn landed 2026-09-18: `tegmentum:ai-chat/
    text-generation-chat` capability WIT (additive, own
    package to keep single-turn exporters unchanged) + adapter
    `TextGenerationChatGuest` impl bridging onto
    `llm-engine.session.generate(list<message>, ...)` +
    `ComposedGuestHost::generate_chat` host method +
    `via_composed_guest.rs` routing all `messages[]` through.
    First attempt on 2026-09-18 discovered a wasmos-compose
    outer-instance emit bug (kind_counter accounting gap in
    pass-4 wrapper synthesis: the emit loop bumped for the
    export's alias but not for the top-level export itself,
    so consecutive exports crossed source indices); fixed
    upstream at wasmos-compose b8379f41.
    True incremental streaming landed 2026-09-18: the
    `text-generation-chat` interface grew a
    `stream-generation` resource (`next() -> option<chat-
    event>`) + a `generate-chat-stream(messages, options) ->
    stream-generation` opener; the adapter wraps the
    imported `llm-engine.generation` handle in a
    `StreamGenerationImpl` with terminal-event bookkeeping;
    `ComposedGuestHost::generate_chat_stream` returns an
    `impl Stream<Item = Result<Event>>` via
    `futures_util::stream::unfold`; the SSE handler routes
    `stream: true` through it and flushes each frame as the
    satisfier produces it.  Frame accounting in the
    integration test asserts ≥5 frames for a three-word mock
    echo (opening + 3 words + terminal + DONE) — a buffered
    path could not produce that shape.

  **Upstream blockers preventing "make it real":**

  1. `wasmos_compose::compose` slice-2b — the pass-4 wrapper
     synthesis mis-references type indices on dense outer-
     import graphs (wasi:http's resource-rich surface is a
     natural trigger).  Kanidm-wasm slice-2b reproducer at
     `wasmos/crates/wasmos-compose/tests/kanidm_wasm_slice2b_repro.rs`;
     the fix that closes it likely closes the openai-remote
     composition too.
  2. `wasmos_runtime` doesn't expose its internal resource
     table to a caller-provided `WasiHttpView`.  Even with
     the compose block cleared, hosting an openai-remote
     composed guest through `wasmos_runtime::add_all_to_linker`
     needs table sharing.  Local sidestep (owning the table
     directly and dropping the wasmos wrapping) would break
     the "wasmos is the host layer" rule
     (memory: [[feedback_composition_uses_wasmos]]); the
     right fix is native `wasi:http` inside
     `wasmos_runtime::add_all_to_linker` upstream.

  Both blockers are wasmos-side.  Cognition-side, the D.3
  substrate is complete — any satisfier composing cleanly
  becomes a real backend by dropping its composed .wasm into
  `dist/`.

## 6. Explicit non-goals

Naming what's OUT of scope so option lists stop drifting:

- **Building a wasmtime backend directly.** wasmos owns this.
- **Native (non-wasm) execution.**  Wasm-first; native runners
  wire their own `SourceStore`.
- **Browser-side runtime primitives.**  Comes via wasmos-browser
  + §67 phases.
- **Novel WIT tooling.**  Consumes upstream `wit-parser` +
  `wit-bindgen`.
- **Duplicating xet-wasm's compat engine.**
- **VelaFlow itself.**  Framework provides the graph, not the
  UI.
- **Bespoke async runtime.**  Committed to `tokio`.

## 7. Current-state map

| Item | Track | Status |
|:-----|:-----:|:-------|
| 21 in-tree foundation crates | B | landed (Phase 1) |
| ~299 tests, 0 red | — | landed |
| `cognition-pipeline-runtime::drive_node` | B | landed; `drive_to_completion` initial slice shipped |
| **PipelineGraph → TypedPlan sweep** | **B.0** | complete (362aa7f — PipelineGraph + legacy shims deleted; every foundation-layer entry point is TypedPlan-only) |
| Bare `cognition` crate | **A** | shipped |
| `cognition::classify()` end-to-end | A.2.1 | shipped via `ImageClassifier` trait; real backend impl pending |
| `cognition::detect()` end-to-end | A.2.2 | shipped via `ObjectDetector` trait; real backend impl pending |
| `cognition::embed()` end-to-end | A.2.3 | shipped via `Embedder` trait; real backend impl pending |
| `cognition::generate()` end-to-end | A.2.4 | shipped — delegates to `cognition_llm::Cognition` (MockEngine round-trip green) |
| `cognition::transcribe()` end-to-end | A.2.5 | shipped — delegates to `cognition_audio::SpeechRecognizer` |
| `cognition::track_hands()` end-to-end | A.2.6 | shipped via `HandTracker` trait; TypedPlan-composed backend lands via B.3 |
| `pipeline run` CLI verb (xet-wasm) | B.2 | shipped in xet-wasm/crates/cognition-cli (cmd_pipeline_run + --dry-run + --input + --permissions) |
| Hand-landmark graph-mode E2E (== track_hands) | B.3 | **LIVE 2026-09-22** — non-ML stages (6, 31 tests) + composed ML guests + `cognition-hand-landmark-runner` + `hand_tracker_concrete.rs` all live; end-to-end runs against real MediaPipe fixtures produce 21 landmarks/frame after two byte-handling fixes in the palm-detect + landmarks-model components (short-read loop + INPUT_NAME "input_1"). See `crates/cognition-hand-landmark-runner/docs/CUSTOM-OPS.md` for diagnosis. Prior "custom ops rejected" claim was wrong — MediaPipe's current models use only builtin ops. |
| VelaFlow feasibility spike | B.4 | emit-format spike shipped (`TypedPlan::to_xyflow_json()`); live-pipeline render lands when the LiteRT/MediaPipe model-side barrier clears |
| `template_matching_desktop` shape | C.1 | shipped as `cognition-template-matching-demo`; concrete driver awaits MediaPipe wasm component set |
| `face_detection_desktop_live` shape | C.2 | shipped as `cognition-face-detection-demo`; second pilot per the C-track pattern |
| `/v1/chat/completions` via cognition::generate() | D.2 | shipped (a158b84) — legacy handler retired, buffered + SSE + tool-calls all via verb path |
| Hand-landmark ML components (palm-detect + landmarks-model) | B.3 | shipped (b3cf388, ae5316e) — pipeline-shaped wasm components exporting `tegmentum:cognition-vision/{detect,landmarks}@1.0.0` |
| Hand-landmark non-ML §18 components (nms/roi-extract/…) | B.3 | shipped (3ed11d8) — six wasm-component wrappers around the pure-Rust runtime crate |
| LLM-engine WIT slot substrate (satisfiers + adapter + compose + host + server + bin) | D.3 | live end-to-end (0e6d093→a19d85b); three satisfiers (mock, scripted, openai-remote); openai-remote compose blocked upstream (wasmos-compose slice-2b) |

## 8. Answered decisions

Every open decision from v3 is now pinned.  Reference for the
record:

1. **`detect()` delegation target.** ✅
   `detect-component-wasmos-linked` — composed wasm via
   wasmos-runtime-api with `host:onnx-runtime` +
   `host:artifact-service` wired.
2. **`transcribe()` delegation target.** ✅
   `cognition-audio::SpeechRecognizer` trait; two impls
   (`cognition-whisper-cpp` native, `cognition-whisper-ort`
   ONNX).  ModelResolver picks per model.
3. **`track_hands()` composition.** ✅ Compose via
   TypedPlan internally.  Dogfoods the foundation stack;
   creates a Track A → Track B dependency chain (see §5).
4. **`CognitionError` shape.** ✅ One top-level enum with
   variants (`ModelNotFound`, `RuntimeFailed(RuntimeError)`,
   `Validation(Diagnostic)`, `Cancelled`, `Custom`).
   Uniform matching; developer handles one type.
5. **VelaFlow spike (B.4) timing.** ✅ After Track B.3.
   VelaFlow renders a real hand-landmark pipeline running
   end-to-end, not a synthetic one.

## 9. Phase 2 exit dependency chain

Given `track_hands()` composes via TypedPlan internally, the
Phase 2 exit criterion "all six verbs work end-to-end" pulls
in a subset of Track B.  Concrete sequence:

1. **B.0** *(landed, 362aa7f)* — PipelineGraph → TypedPlan
   workspace sweep.  Precondition for everything downstream
   that touches the composition record.
2. **Track A verbs 1-5** *(shipped)* — classify / detect /
   embed / generate / transcribe.  Independent of Track B
   once B.0 lands; delegate to existing lanes via
   trait-shaped backend seams.
3. **B.1** *(initial slice shipped)* — `drive_to_completion`
   on top of `drive_node`.  Precondition for stream-mode
   verbs to work end-to-end.
4. **B.3** *(LIVE 2026-09-22)* — Hand-landmark
   graph-mode E2E.  Same deliverable as `track_hands()`
   shipping — the composed TypedPlan `track_hands()` builds
   IS the hand-landmark pipeline B.3 delivers.  Every
   framework-side piece is live (non-ML stages, composed ML
   guests, `cognition-hand-landmark-runner` host,
   `hand_tracker_concrete.rs` example, `tests/host_plumbing.rs`,
   `scripts/native-build.sh` workaround).  Real inference
   against MediaPipe fixtures LIVE — 21 landmarks/frame.
   Runtime barrier was NOT custom ops (prior claim was wrong);
   actual fix was 30 LOC across two composed guest crates
   (short-read loop + INPUT_NAME "input_1").  See
   `crates/cognition-hand-landmark-runner/docs/CUSTOM-OPS.md`.
5. **Track A verb 6** *(shipped at API layer)* —
   `track_hands()` — concrete backend arrives with B.3.
6. **Phase 2 exits** — all six verbs live in `cognition`
   crate with real backing once B.3 ships.
7. **B.4** — VelaFlow end-to-end render (emit format
   already spiked).
8. **Phase 3-4** — Track C (MediaPipe realization) +
   Track D (LLM Runtime alignment) proceed.  D.2 first tier
   landed (openai-server + chat-cli + reference example);
   round 2 covers remaining in-tree consumers.

### Actual delivery order (as-shipped log)

The as-shipped ordering diverged from the planned chain
because the Track A verbs decoupled from B.0 by taking
caller-supplied trait backends instead of composing via
TypedPlan directly.  The trait-shaped approach lets the
verb surface ship *before* the composition sweep completes;
concrete backends land per lane as the underlying runtime
work does.

- **A.1** shipped — bare `cognition` crate + six verb builder
  shells + `CognitionError` + `ModelResolver` trait +
  `AlwaysMissingResolver`.
- **A.4** shipped — `MapResolver` + `CompositeResolver` +
  `LocalPathResolver` default resolver impls.
- **A.2.4** shipped — `generate()` delegates to
  `cognition_llm::Cognition` (real Rust engine + resolver).
- **A.2.5** shipped — `transcribe()` delegates to
  `cognition_audio::SpeechRecognizer` (existing native trait).
- **A.2.3** shipped — `embed()` defines its own `Embedder` +
  `AsyncEmbedder` trait pair (in-tree embedding lanes are
  wasm-component-hosted, no native trait to reuse).
- **A.2.1** shipped — `classify()` defines `ImageClassifier`
  + `AsyncImageClassifier` trait pair.
- **A.2.2** shipped — `detect()` defines `ObjectDetector` +
  `AsyncObjectDetector` trait pair.
- **A.2.6** shipped — `track_hands()` defines `HandTracker`
  trait; returns `LandmarkStream = Pin<Box<dyn Stream ...>>`.
- **A.3 partial** shipped — three runnable examples
  (`generate_mock.rs`, `transcribe_stub.rs`,
  `resolvers_compose.rs`).
- **B.1 initial slice** shipped —
  `cognition-pipeline-runtime::drive_to_completion` on top of
  `drive_node`; topological rounds, source-supplier
  termination, `CompletionReport { steps, rounds }`.
- **B.2** shipped in `xet-wasm` (`cmd_pipeline_run` in
  cognition-cli) — pre-existing, ties into B.1 when a
  manifest compiles to a graph-mode plan.

Verb surface is complete at the API layer; each A.2.x
sub-track's actual runtime backing lands when the underlying
wasm/native lane's driver is written.  The pattern is the
same for every verb: caller supplies an `Arc<dyn X>` at
`.backend(...)` / `.runtime(...)` / `.recognizer(...)`.

Also shipped:

- **B.0 (workspace-sweep complete, 362aa7f)** — Full
  migration landed across every foundation layer.
  `cognition-typed-plan` seven-method fluent builder API +
  two-part canonical form for content-addressed identity;
  every parser / validate / compile / plan-derivation /
  canonical-encode / inspection / runtime entry point is
  TypedPlan-only.  Legacy PipelineGraph + Node + Edge and
  every legacy shim (`compile`, `compile_with_chains`,
  `validate`, `auto_accept_chains`, `expand_chains`,
  `to_typed_plan`) are deleted.  Auto-accept semantics move
  to wac composition time (TypedPlan bindings carry one tag
  per edge, not producer/consumer pairs).  Two demo crates
  (`cognition-hand-landmark-demo`, `cognition-transformers-js`)
  and every internal caller flipped.
- **D.1** — cognition-llm surface confirmed to match
  `generate().session()` needs; no cognition-llm changes
  required.  Bridge is `tokio::task::spawn_blocking` in the
  verb's `.session()` / `.user()` implementations.
- **D.2 first tier (a158b84)** — reference implementation at
  `crates/cognition/examples/openai_style_handler.rs`;
  `cognition-chat-cli` interactive verb-based CLI;
  `cognition-openai-server` fully flipped —
  `/v1/chat/completions` now routes exclusively through
  `handle_chat_completions_via_generate` with buffered + SSE +
  tool-call parity, and the legacy handler is deleted.

Still open:

- **B.3** — hand-landmark pipeline composed via TypedPlan.
  Framework-side complete: non-ML stages ship, ML guests
  compose, `cognition-hand-landmark-runner` hosts them,
  `hand_tracker_concrete.rs` drives them, `tests/host_plumbing.rs`
  verifies the plumbing, `scripts/native-build.sh`
  canonicalizes the wsvm-clang workaround.  Remaining barrier
  is model-side, not framework — stock LiteRT rejects
  MediaPipe TFLite custom ops; unblock via TFLite preprocessing,
  a `mediapipe_custom_ops` LiteRT build, or ORT/ExecuTorch
  sibling compose scripts.
- **B.4** — VelaFlow end-to-end render against a live B.3
  pipeline (spike already landed for the emit format).
- **C** — MediaPipe realization (Phase 3) — corpus expansion
  one crate at a time as the underlying wasm components are
  written.
- **D.2 per-downstream migrations (round 2)** — additional
  in-tree LLM consumers flip to `cognition::generate()`.
  openai-server flip landed; other consumers can migrate
  independently.

## 10. Slice-picking anchor

Future `what's next?` option lists MUST be tagged to a track
+ sub-track (e.g. "A.2.1 landing", "B.2 landing", "C.1
prerequisite").  Options outside the four tracks are on the
non-goals list until this doc revises.

B.0 has landed, so §9's dependency chain has advanced: the
TypedPlan-only foundation is in place, Track A verbs 1-5
ship at the API layer with real backend hooks, B.1's initial
slice powers `drive_to_completion`, and B.3 is
framework-side complete (concrete driver + example +
plumbing tests + wsvm-clang workaround all shipped).  The
near-term critical path shifts to whichever unblocks
end-to-end MediaPipe hand-tracking output: the model-side
LiteRT / MediaPipe custom-ops resolution (out-of-tree
work), and — once that clears — the **B.4** end-to-end
xyflow render against a live pipeline.
