# Tegmentum Cognition Component Pipeline Framework

## Implementation Design

### Status

- **Status:** Proposed / queued design work (not yet started)
- **Filed:** 2026-08-29
- **Companion specs (read together):**
  - [`cognition-tri.md`](./cognition-tri.md) — TRI + 8-phase capability/pipeline/resolver/lockfile/distribution architecture this pipeline framework sits atop
  - [`cognition-semantic-model-framework.md`](./cognition-semantic-model-framework.md) — the sister spec (sibling layer): AI-specific model packaging + HuggingFace importer + Transformers.js facade that sits ATOP this generic pipeline framework
- **Ownership boundary:** WasmOS owns generic pipeline IR/runtime;
  Cognition supplies AI semantics + reusable AI pipeline components;
  Vela/VelaFlow provides the visual programming environment.

### Primary repositories

Recommended initial organization:

```text
cognition/
    cognition-core
    cognition-pipeline
    cognition-pipeline-wit
    cognition-registry
    cognition-media
    cognition-vision
    cognition-audio
    cognition-model

wasmos/
    wasmos-component
    wasmos-pipeline-runtime

vela/
    velaflow
    velaflow-components

tools/
    cognition-pipeline-cli
```

The exact repository split may be adjusted to match existing Tegmentum repository conventions. The architectural boundaries described here should remain stable.

---

## 0. Relationship to existing shipped architecture

This is the third spec in the trio. Position:

```text
┌──────────────────────────────────────────────────────────┐
│  cognition-semantic-model-framework.md                   │
│  ├─ Model Package (CMP) archive format                   │
│  ├─ .cog pipeline source language + cognitionc compiler  │
│  ├─ HuggingFace importer                                 │
│  ├─ Transformers.js facade                               │
│  ├─ Generation framework (KV cache, samplers)            │
│  └─ AI-shaped conveniences                               │
├──────────────────────────────────────────────────────────┤
│  cognition-component-pipeline-framework.md  (THIS DOC)   │
│  ├─ Generic typed component pipeline IR                  │
│  ├─ WIT-derived compatibility                            │
│  ├─ Adapter discovery + no-silent-scaffolding rule       │
│  ├─ Streaming + backpressure + synchronization policy    │
│  ├─ Pipeline-as-component recursive composition          │
│  ├─ VelaFlow visual editor                               │
│  ├─ MediaPipe import layer                               │
│  └─ Domain-neutral: PDF/DICOM/FHIR/HTTP pipelines too    │
├──────────────────────────────────────────────────────────┤
│  cognition-tri.md  (SHIPPED)                             │
│  ├─ Tegmentum Resource Identifier                        │
│  ├─ Capability TRIs (transcribe/embed/classify/…)        │
│  ├─ Manifest + PipelineManifest CBOR canonical form      │
│  ├─ CapabilityResolver + constraint model                │
│  ├─ Lockfile (§D pin policy)                             │
│  ├─ Distribution (ArtifactLocator + providers)           │
│  └─ Engine adapters (ORT/LiteRT/TVM/ExecuTorch)          │
└──────────────────────────────────────────────────────────┘
```

**This spec is the middle layer:** generic typed component pipelines,
domain-neutral, usable outside AI. The semantic-model spec above adds
AI-specific packaging + importers. Both compose with the TRI system
below.

### Cross-reference table — what's shipped vs queued

| Spec section | Existing shipped implementation | Notes |
|---|---|---|
| §5 MediaPipe → Cognition mapping (Calculator → Component operation, Stream edge, WIT contract) | **Shipped (2026-09-09)** | `cognition-pipeline::{Pipeline, StageSpec, TypeTag}` implements the "typed component operation" model; per-solution MediaPipe mapping table + Level-1 catalog live via `cognition import mediapipe list-solutions [--json]` + `describe <slug> [--json]` — 15-entry catalog covering vision/text/audio with per-solution capability + component-chain extraction plan. |
| §6 Generic Pipeline IR (`Pipeline` / `Node` / `Edge`) | **Shipped** | `cognition-pipeline::Pipeline` + `ResolvedStage` + `TypeTag` + `EdgeConfig` distinguishes `Value` / `Stream` / `Resource` edge modes with per-edge `BackpressurePolicy` (§25) + per-node `SyncPolicy` (§24) + `ExecutionMode` (§22).  §21 cross-stage enforcement (E1040 / E1041) + §22 mode enforcement (E1050 / E1051) + §24 sync validation (E1052 / E1053 / E1054) all live.  Reference dispatch (in-process queue + sync matcher) at `scheduler_reference`; production scheduler stays WasmOS-side per §60. |
| §7 Pipeline Identity (logical + content) | **Shipped** | `PipelineManifest.id: ResourceId` (`teg:pipeline/…@sha256:…`) |
| §8 Component References | **Shipped** | Every stage's `component: ResourceId` (digest-pinned per §D of TRI spec) |
| §9 WIT as type system | **Shipped** | `wit/spec/*.wit` — 8 packages (transcribe/recognize/embed/classify/detect/ocr + pre + post) |
| §10 Semantic types beyond WIT (NCHW vs NHWC, colorspace, range, layout) | **Shipped (2026-09-06)** | `cognition_pipeline::semantic::SemanticMetadata` with closed-enum `Layout` (NCHW/NHWC/NC/N), `ColorSpace` (RGB/BGR/Gray/RGBA/YUV), `ValueRange` (0..1, -1..1, 0..255, Custom), free-form `domain`.  Sibling `compatible()` fn checks two SemanticMetadata for §11 hard compatibility: matched-when-both-set, widen-when-either-absent, hard-fail on mismatched fields.  Adapter-path suggestion for lossy layout transforms deferred to §11's adapter registry side. |
| §11 Compatibility Model (`Direct` / `Adaptable` / `Incompatible`) | **Shipped** | `cognition_pipeline::compatibility::{Compatibility, CompatibilityError, AdapterPath, AdapterRegistry, AdapterLoss, AdapterSpec}` — three-variant enum (`Direct` / `Adaptable { candidates }` / `Incompatible { reasons }`) with typed `CompatibilityError::NoAdapterPath`; `TypeTag::accepts` bool path is preserved for the fast filter, richer enum is what the diagnostic + editor paths return |
| §13 Adapter Registry | **Shipped alongside §11** | `AdapterRegistry::{register, find_paths}` in `cognition-pipeline/src/compatibility.rs`; up-to-3 shortest adapter paths surfaced through the E1032 formatter (§32) with per-step `AdapterLoss` annotations |
| §14 Component Registry (WIT introspection, discovery queries) | **Shipped (2026-09-09)** | `SpecRegistry` in cognition-pipeline supplies per-component type signatures via `get` / `get_exact`.  Broader queries now shipped: `consumers_of(tag)` / `producers_of(tag)` / `adapters_from_to(from, to)` for the "who consumes X / produces Y / adapts X→Y" discovery patterns §14 called for.  `iter()` for exhaustive walks (dumping the registry, building an adapter graph, spec-hygiene checks). |
| §15 Components vs Operations (one component = many ops) | **Shipped 2026-09-15** | `PipelineStageState` gained an optional `operation: Option<String>` field (additive-serde, back-compat with pre-§15 snapshots via `#[serde(default)]`). `PipelineStageState::new` keeps the pre-§15 shape; `PipelineStageState::with_operation` produces the §15 shape. Validation now catches: two stages sharing a `component_ref` without declaring `operation` on both, mixed op / no-op declarations on one component, and two stages naming the same operation. `PipelineState::group_by_component` returns the schedule the runtime instantiates: one component per group, dispatch each stage's operation to the matching export. `op_label()` prints `"component::operation"` for §15 stages, `"component"` otherwise. Factory dedupe follow-on landed 2026-09-15: `StageFactory::hydrate_group` default method walks the group via `hydrate` for back-compat; `PipelineState::hydrate` iterates `group_by_component()` groups so factories overriding `hydrate_group` share ONE component instance per group. Manifest-wire surface bump also landed: `PipelineStage::component_ref()` accessor + `PipelineManifest::group_by_component` + `PipelineManifest::validate_operation_groups` + `OperationGroupError` (mirrors continuity's rules on the manifest wire). |
| §16 Pipeline as Component (recursive composition) | **Shipped 2026-09-15 (StageSpec derivation + runtime dispatch)** | Static-composition linker (§43 of semantic-model-framework) IS shipped via `wac plug`.  Type-check side: `cognition_pipeline::pipeline_as_component::derive_stage_spec(&PipelineManifest, &SpecRegistry) -> Result<StageSpec, PipelineAsComponentError>` walks the inner manifest and returns a StageSpec whose `id` is the inner pipeline's own TRI + endpoint TypeTags lifted from first/last stage.  Runtime side: `InnerPipelineDispatcher` wraps `(Pipeline, DispatcherRegistry)` and implements `StageDispatcher` so an outer pipeline invokes the inner via `run_pipeline` when its stage fires.  Convenience `register_into(&mut DispatcherRegistry)` for the standard `register_for_component(kind, name, self)` wire-up.  Empty inner surfaces `DispatchError::DispatchFailed`.  8 unit tests: derive-spec x5 + runtime x3 (standalone dispatcher end-to-end, outer-drives-inner end-to-end, empty-inner failure). |
| §17 Task Interface Layer | **Shipped** | 6 semantic capability WITs |
| §19 Engine-neutral inference | **Shipped** | `cognition_runtime::{Engine, Registry}` + 4 concrete engine adapters |
| §22 Execution Modes (request/response, streaming, session) | **Shipped (2026-09-09)** | `cognition_pipeline::stream::ExecutionMode::{RequestResponse, Streaming, Session}` + wire mirror on `cognition_manifest::pipeline::PipelineManifest::execution_mode`.  `Pipeline::validate` enforces §22.2 (Streaming pipelines reject Resource edges — E1050) and §22.3 (Session pipelines require at least one stateful stage — E1051).  Serde form kebab-case; default `RequestResponse` elides on wire.  CLI: `cognition pipeline validate|resolve` surface `execution_mode` in both text + `--json` output. |
| §23 Stream Representation (`sample<T>` with sequence + optional timestamp) | **Shipped** | Rust: `cognition_pipeline::stream::Sample<T> { sequence: u64, timestamp: Option<u64>, value: T }` with `.map()`, `.with_timestamp()`, serde roundtrip.  WIT: `wit/spec/stream.wit` ships `cognition:streaming@1.0.0` with `sample-metadata { sequence: u64, timestamp: option<u64> }` — WIT lacks generics, so per-payload sample records (e.g. `transcript-delta-sample { meta: sample-metadata, delta: string }`) compose with `sample-metadata` from downstream capability WITs. |
| §24 Synchronization (`latest` / `zip` / `timestamp`) | **Shipped (2026-09-09)** | `cognition_pipeline::stream::SyncPolicy::{Zip, Latest { trigger_port }, Timestamp { tolerance_ns }}` + wire mirror.  `PipelineManifest::node_sync_policies: BTreeMap<usize, SyncPolicy>` carries per-stage settings.  Validation: E1052 rejects non-Zip on non-Streaming pipelines; E1053 bounds-checks `Latest.trigger_port` against the stage's input count; E1054 rejects sync-policy entries on unknown stage indices.  WIT variants at `cognition:streaming@1.0.0/types/sync-policy`. |
| §25 Backpressure (`backpressure` / `drop-oldest` / `latest-only`) | **Shipped** | `cognition_pipeline::stream::BackpressurePolicy::{Backpressure, DropOldest, DropNewest, LatestOnly, Bounded { capacity }}` + wire mirror on `PipelineEdge`.  Serde internally-tagged (`{"kind":"drop-oldest"}`).  WIT variants at `cognition:streaming@1.0.0/types/backpressure-policy` — `queue-full` runtime error with capacity + sequence detail records for the scheduler to surface on Bounded overflow. |
| §26 Scheduler | **Deferred to WasmOS** | Correct per §60 ownership boundary |
| §27 Execution Hints vs Semantics | **Shipped** | `Candidate` in `cognition-resolver` distinguishes requirements from preferences via `Requirement<T> = Require(T) | Prefer(T)`.  Per-node exposure via `PipelineManifest::stage_hints: BTreeMap<usize, StageHints>` (§27 wire form) + `cognition_resolver::stage_hints::{stage_hints_to_constraints, merge}` (folds per-stage StageHints into pipeline-wide ResolveConstraints; per-stage overrides pipeline-wide when both set a field). |
| §28 Memory Model (resource handles, zero-copy) | **Shipped (pipeline side); transport analog live** | Pipeline-level: `EdgeMode::Resource` (§6) + `NodeLifecycle::Resource` / `StreamProcessor` (§21) let a stage pass a Component Model resource handle by reference across an edge; §21 validation (E1040) enforces stateful endpoints on both sides.  Transport-level (§65 TRI amendment G): `TAG_LIST_U8_VIEW` / `TAG_LIST_F32_VIEW` / `TAG_LIST_S64_VIEW` zero-copy view tags in `wasm-cm/crates/wasmcm-value-codec/src/codec.rs` provide byte-identical zero-copy fast paths for homogeneous list payloads — `cognition-runtime::tensor` consumes them. |
| §29 CPU/GPU independence | **Design intent locked in** | Engine adapters + Registry select at load time |
| §30 Capability Resolution (env-aware backend selection) | **Shipped** | `cognition_resolver::CapabilityResolver` + `ResolveConstraints` |
| §31 Pipeline Compiler (`cognition pipeline compile`) | **Shipped 2026-09-14** | `xet-wasm/crates/cognition-cli/src/main.rs::cmd_pipeline_compile` — orchestrates the full phase pipeline (parse → resolve identities → load WIT contracts → construct port graph → type-check → semantic compatibility → resource/lifecycle → cycle analysis → capability check → stream policy check → execution plan generation). Every phase is `✓`-ticked in human mode; failure attaches a `phase=<name>` label (via `phase_name_for` mapping every `ValidationError` variant to the compilation phase where it was detected) alongside the §32 structured diagnostic. `--trace` emits per-phase markers to stderr for debugging; `--json` returns the phase label + error kind + diagnostic body as top-level fields. On success emits the composed `ExecutionPlan` (capability / wit_contract / implementation / engine / target / artifacts / stages). Test coverage at `xet-wasm/crates/cognition-cli/tests/verbs.rs::{pipeline_compile_reports_phase_on_diagnostic_failure, pipeline_compile_rejects_unknown_flag, pipeline_compile_requires_a_path}`. |
| §32 Validation diagnostics (structured, node-context) | **Shipped** | `ValidationError::formatted(&AdapterRegistry)` at `cognition-pipeline/src/pipeline.rs:433` renders every validation-error variant in the §32 structured format — E1010 empty, E1020/E1021/E1022 unknown component / missing implementation spec / ref, E1023 TRI mismatch, E1032 incompatible edge (with `source:` / `target:` blocks + `Known adapter paths:` populated from `AdapterRegistry::find_paths` top-3), E1040/E1041/E1042 resource-mode / stream-mode / edge-count. `Display` stays terse for log lines; `formatted()` is what CLI / VelaFlow / VS Code / CI render. Test coverage at `pipeline.rs::tests::{formatted_type_mismatch_suggests_adapter_paths, formatted_type_mismatch_says_none_when_no_adapters, formatted_covers_every_variant}`. |
| §33 Pipeline Serialization (deterministic canonical) | **Shipped** | `cognition-manifest` CBOR canonical form |
| §36 Reproducibility (floating vs locked) | **Shipped** | `cognition-lockfile` + `PinPolicy::{RequireDigest, AllowVersion}` |
| §42-§52 VelaFlow | **Shipped 2026-09-14 (full editor)** | Read-only viewer at `web/src/PipelineGraphPanel.jsx`; read-write editor at `web/src/VelaFlowEditorPanel.jsx` (1595 LoC after six slices this session): 20 blessed palette entries with type-tags + `.configFields` schemas covering 13 stage families (LLM_GEN / LLM_EMBED / image-resize / image-normalize / audio-decode / log-mel / classify / detect / recognize / transcribe / synthesize / tokenize / rerank), including §43 multimodal StageSpecs. Client-side validator flags type-tag mismatches + cycles with red-edge/red-node overlay. Inspector panel with edit-in-place label/package + typed ConfigEditor (number / integer / bool / select / text widgets). Three node-creation paths (dropdown+double-click, drag-from-palette chip strip, HTML5 drop). Bounded 200-entry undo/redo history with Ctrl-Z / Ctrl-Shift-Z / Ctrl-Y bindings. Live `.wac` preview panel with copy-to-clipboard. `.wac` upload/parse-back via `parseWacToGraph` (round-trips serializeWac output). Snap-to-grid toggle at 20px pitch. Named checkpoints + graph-diff view (`computeGraphDiff` shows added/removed nodes + edges + per-field config changes). `.wac` source export via topological `serializeWac`. serializeGraph round-trips paletteKey + config. Live-profile column reading `velaflow.profile.v1` localStorage. Session commits: 1cf3f6a (inspector + validator + .wac export) · dd418d2 (config forms + undo/redo) · 5210366 (drag-from-palette) · edddd29 (live .wac preview) · 2900970 (snap-to-grid + .wac upload) · 0a8ed13 (checkpoints + diff view). |
| §55 Execution Plan | **Shipped** | `cognition_runtime::plan::ExecutionPlan` + `PlanStage` |
| §56-§57 Security + Trust | **Shipped (declarations + runtime enforcement)** | `cognition-certification` shipped for signing.  `cognition_manifest::pipeline::{PermissionSet, Permission, FilesystemPermission, NetworkPermission, CustomPermission}` land the per-component capability declaration wire (2026-09-09).  Runtime enforcement landed 2026-09-14 in `cognition_pipeline::enforcement` at `xet-wasm/crates/cognition-pipeline/src/enforcement.rs`: `PermissionGuard` trait + concrete `WasiFilesystemGuard` / `WasiSocketsGuard` (host allowlist w/ one-level wildcard `*.example.com`) / `CameraGuard` / `MicrophoneGuard` / `GpuGuard` / `ClipboardGuard` / `LocationGuard` / `CustomGuard`, all deny-by-default; `PermissionChain::cognition_defaults()` ships the deny-all baseline.  `enforce_pipeline_permissions(pipeline, manifest_permissions, chain)` walks every stage; `run_pipeline_with_enforcement(...)` gates dispatcher fire with a new `DispatchError::PermissionDenied { stage_index, guard, violation }` variant.  `WasiFilesystemGuard::allowed_preopens(&PermissionSet) -> Vec<(String, String)>` returns the `(host_path, guest_path)` pairs a wasmtime `WasiCtxBuilder::preopened_dir` caller expects.  Browser-side surface is a pure-Rust `BrowserPermissionsBridge` trait (wasm-bindgen impl lives in the browser crate — cognition-pipeline stays browser-agnostic).  CLI wired: `cognition pipeline run --permissions <manifest.json>` loads a caller-supplied `BTreeMap<usize, PermissionSet>`; the default chain refuses declared Camera / FS / Network / etc. before dispatch fires.  34 unit tests + 3 CLI integration tests cover the guard vocabulary, chain short-circuit, host-wildcard rejection of attacker suffixes, filesystem mode discipline, pipeline-walk enumeration, `allowed_preopens` extraction, and serde roundtrip on `PermissionViolation`. |
| §58 Model Cache Integration | **Shipped** | `cognition-store` + `cognition-distribution` |
| §60 Ownership Boundary | **Design intent locked in** | Current split matches: cognition-pipeline is generic today; AI-specific semantic types live in cognition-capability |
| §61 Proposed Rust Crates | **Shipped as different names — ~56 cognition-* crates in the workspace** | The original spec's naming (cognition-pipeline / cognition-manifest / cognition-runtime / cognition-resolver / cognition-lockfile / cognition-distribution / cognition-capability / cognition-cli) coalesce cleanly per TRI §A amendment. Since then the workspace has grown to ~56 `cognition-*` crates spanning engine adapters (ggml/ort/tvm/litert/executorch/openvino), LLM runtime (cognition-llm + phase-adapter siblings), continuity substrate (cognition-continuity + cognition-continuity-cli), tokenizers, capability runners (embed / gliner / t5 / vit), and satisfiers per engine. `cargo tree -p cognition-cli` gives the live topology. Sibling entry in the semantic-model-framework spec §67 mirrors this. |
| §62 CLI | **Shipped 2026-09-14 (LLM stage dispatch wired)** | Every earlier verb shipped as before, plus: `cognition pipeline run --input <text>` now dispatches Model stages through a real LLM StageDispatcher (`LlmStageDispatcher` at `xet-wasm/crates/cognition-cli/src/main.rs`) that inspects `stage.component.name` to pick the verb (llm-chat / llm-complete / llm-embed / llm-rerank), decodes the Payload, invokes an in-tree `MockLlmBackend`, and encodes the outcome back. Real adapters override by registering their own dispatcher for the same `(Implementation, "llm-*")` name keys. `--dry-run` still short-circuits before dispatch. Five integration tests cover every verb + the dry-run guard. |
| §63 Pipeline testing | **Shipped 2026-09-14 (library + CLI)** | Library: `PipelineTests / PipelineTestCase / TestInput / TestAssert / CaseOutcome / run_pipeline_tests / DefaultInputLoader` at `xet-wasm/crates/cognition-pipeline/src/embedded_tests.rs` — TOML file format ([[case]] arrays or single-case files); per-stage assertions on `text` / `contains` / `media_type` / `byte_len`. CLI: `cognition pipeline test <manifest> <tests.toml> [--json]` at `xet-wasm/crates/cognition-cli/src/main.rs` (xet-wasm e41f5b9). Runnable without VelaFlow per spec hard rule. |
| §64 Component conformance tests | **Shipped (2026-09-09)** | `cognition_pipeline::conformance` module ships `InterfaceConformanceSuite` (per-interface reusable test suite) + `InterfaceConformanceReport` — a caller registers a suite for an interface TRI, then runs it against each implementation of that interface for a uniform pass/fail matrix.  Sibling to `cognition_llm::conformance` (LLM-engine conformance already shipped); this is the component-side surface. |
| §65 Determinism declarations | **Shipped (2026-09-09)** | `StageSpec::determinism: Determinism { Unspecified \| BitIdentical \| Numerical \| NonDeterministic }` with `with_determinism` builder.  Caching / memoization / golden-vector runners consult it to decide whether a stage's output is safe to reuse / assert bit-identical.  Default `Unspecified` keeps existing callers wire-compatible. |
| §71 Implementation Phases | **Phases 1-4 partially shipped; Phase 0 (VelaFlow spike) is a prereq for §42-§52** | |

### What this framework adds beyond the current architecture

1. **Rich compatibility model** (§11) — `Direct` / `Adaptable` /
   `Incompatible` with adapter path search.  **Shipped** in
   `cognition_pipeline::compatibility` alongside the §13 adapter
   registry; the `TypeTag::accepts` bool path is preserved as the
   fast filter.
2. **Semantic type metadata layer** (§10) — NCHW vs NHWC, colorspace,
   range, layout above the WIT ABI contract.
3. **Adapter registry + path search** (§13) — bounded shortest-path
   through adapter graph with scoring (loss / CPU-GPU transitions /
   memory copies / latency).  **Shipped** via `AdapterRegistry::{register,
   find_paths}`; top-3 candidate paths surface through the E1032
   diagnostic formatter (§32) with per-step `AdapterLoss` annotations.
4. **No-silent-scaffolding rule** (§12) — user MUST explicitly accept
   suggested adapter insertions.
5. **Streaming + synchronization + backpressure** (§22-§25) — `sample<T>`
   with sequence + optional timestamp; `latest` / `zip` / `timestamp`
   policies; `backpressure` / `drop-oldest` / `latest-only` / `bounded`.
   **Shipped** as of 2026-09-09: `cognition_pipeline::stream` (Rust
   data model), `cognition_manifest::pipeline`
   (`execution_mode` + `node_sync_policies` wire fields), five new
   validation errors (E1050-E1054), CLI surface, three streaming
   WIT packages (`cognition:streaming@1.0.0` primitives +
   `cognition:transcribe-stream@1.0.0` + `cognition:llm-stream@1.0.0`
   worked examples of the sample-metadata + per-payload-record
   pattern), `StageSpec::input_count` for future DAG multi-input
   stages, and an in-process reference scheduler
   (`cognition_pipeline::scheduler_reference::{StreamQueue,
   SyncMatcher}`, 13 tests) for validation/testing.  120 unit
   tests total.  Production runtime still WasmOS-side per §60
   ownership.
6. **Stateful nodes as Component Model resources** (§21) — trackers,
   audio buffers, recurrent state.
7. **Pipeline-as-component recursive composition** (§16) — a completed
   pipeline exports its own WIT; supports subgraphs without inventing
   a new abstraction.
8. **VelaFlow** (§42-§52, §68-§69) — generic graph editor built against
   `@xyflow/system` (NOT wrapping React Flow); Cognition-specific
   projection sits on top.
9. **MediaPipe import layer** (§39-§40) — three levels: known-solution
   reimplementation, model extraction, `CalculatorGraphConfig` parser.
   **Level 1 shipped (2026-09-09)** as `cognition import mediapipe
   list-solutions [--json]` — hard-coded catalog of 15 known
   MediaPipe solutions (vision / text / audio) with per-solution
   input/output type tags + stage count.  Levels 2 (model extraction
   into `.cognition` archive) + 3 (`.pbtxt` graph parser) remain
   queued.
10. **Domain neutrality** (§59) — same pipeline engine expresses PDF →
    MuPDF → OCR → index; DICOMweb → decode → segmentation → VTK; FHIR →
    terminology → CQL → CDS. Not just AI.

### What this framework does NOT change

- The TRI identity system (`teg:` scheme stays canonical)
- `cognition-runtime::Engine` trait
- `CapabilityResolver` selection algorithm
- `cognition-lockfile` format
- The 6 shipped capability WITs + pre/post WIT packages
- The 4 shipped engine adapters
- The already-shipped `cognition-pipeline::Pipeline` structure
  (this spec's §6 IR IS what's shipped, with new fields to add for
  streaming / edge modes)

### Priority-ordered work queue

**Highest** (unblocks the visual editor + MediaPipe port):

1. VelaFlow xyFlow feasibility spike per §68-§69 (5-day exit criterion
   — render Vela nodes, pan/zoom, drag, connection validation, custom
   edges, no React/Svelte dep)
2. Extend `TypeTag::accepts` → `Compatibility` enum per §11 (`Direct` /
   `Adaptable{paths}` / `Incompatible{reasons}`)
3. Adapter registry + bounded shortest-path search (§13)

**High** (unlocks streaming + MediaPipe hand-landmark demo):

4. Stream edge mode + `sample<T>` representation (§6, §23)
5. Synchronization policies (`latest` / `zip` / `timestamp`, §24)
6. Backpressure policies (§25)
7. Stateful-node lifecycle via Component Model resources (§21)
8. `cognition:vision` types + processors: image / bounding-box /
   detection / landmark / classification (§17, §71 Phase 5-6)
9. Hand-landmark reference pipeline (§18, §71 Phase 8) — MediaPipe-
   equivalent without WebGL

**Medium** (framework completeness):

10. Component vs operation distinction (§15 — one wasm can expose many
    op nodes)
11. Semantic type metadata (§10) — NCHW vs NHWC, colorspace, range
12. Component registry queries (§14) — consumers / producers /
    adapters lookup
13. VelaFlow palette filtering + compatible-target highlighting
    (§46-§48)
14. Per-component capability declarations (§56 — camera / filesystem /
    gpu / network)
15. Structured diagnostics matching §32 format
16. `cognition pipeline validate / resolve / run / graph` CLI (§62)

**Lower** (nice-to-have):

17. MediaPipe importer (§39-§40) — Level 1 known-solution mappings first
18. Streaming visualization + live profiling in VelaFlow (§52)
19. Component conformance suites (§64)
20. Determinism declarations (§65)

The rest of this document reproduces the framework spec verbatim
for permanent reference.

---

# 1. Purpose

Cognition requires a framework for constructing complete AI and media-processing tasks from reusable components.

The motivating examples are frameworks such as:

* MediaPipe
* Transformers.js
* Hugging Face pipelines
* assorted preprocessing/postprocessing wrappers around ONNX, TFLite/LiteRT, ExecuTorch, and other model formats

These systems solve a legitimate problem:

```text
useful task != model inference alone
```

A usable task commonly consists of:

```text
input acquisition
    ↓
decoding
    ↓
normalization
    ↓
preprocessing
    ↓
one or more inference operations
    ↓
algorithmic processing
    ↓
postprocessing
    ↓
tracking/state
    ↓
domain result
```

The current ecosystem generally embeds this pipeline inside Python, C++, or JavaScript framework code.

Cognition will instead represent these operations explicitly as a graph of typed WebAssembly Components.

The primary design principle is:

> AI tasks are typed component pipelines, not JavaScript wrappers around models.

The pipeline framework itself MUST remain domain-neutral.

Cognition is one consumer of a more general WebAssembly Component pipeline facility.

---

# 2. Goals

The framework MUST provide:

1. Typed composition of WebAssembly Components.
2. WIT-derived compatibility between component ports.
3. Explicit preprocessing and postprocessing.
4. Support for multi-model pipelines.
5. Stateful and stateless processing nodes.
6. Streaming and one-shot execution.
7. CPU, GPU, WebGPU, and accelerator-independent semantics.
8. Multiple inference engines.
9. Explicit adapters rather than hidden conversion logic.
10. Deterministic pipeline packaging.
11. Content-addressable model and component references.
12. Pipeline validation before execution.
13. Pipeline visualization and editing.
14. Type-directed component discovery.
15. Browser, native WasmOS, and server execution.
16. MediaPipe-equivalent computer-vision pipelines without depending on MediaPipe.
17. Import/adaptation paths for selected MediaPipe and Transformers.js functionality.
18. Reusable pipelines outside machine learning.

---

# 3. Non-goals

The initial implementation MUST NOT attempt to:

* clone the entire MediaPipe API;
* emulate the MediaPipe calculator ABI;
* embed MediaPipe as a mandatory runtime;
* reproduce Hugging Face pipeline APIs;
* make JavaScript the orchestration layer;
* require WebGL;
* define ML-specific concepts in the generic graph runtime;
* silently insert arbitrary preprocessing;
* infer application semantics solely from a model file;
* make VelaFlow responsible for graph execution;
* make Node-RED the canonical pipeline representation.

MediaPipe compatibility is an import/reimplementation concern, not an architectural dependency.

---

# 4. Architectural Model

The system consists of six logically independent layers:

```text
┌───────────────────────────────────────────┐
│              Task Interface               │
│ detect-hands / transcribe / classify ...  │
├───────────────────────────────────────────┤
│            Cognition Pipeline             │
│ ML/media-specific components + metadata   │
├───────────────────────────────────────────┤
│           Component Pipeline IR           │
│ nodes / ports / edges / resources / policy│
├───────────────────────────────────────────┤
│       Validation + Planning Engine        │
│ WIT types / adapters / scheduling         │
├───────────────────────────────────────────┤
│          WasmOS Pipeline Runtime          │
│ instantiate / connect / schedule / observe│
├───────────────────────────────────────────┤
│          Component Runtime Layer          │
│ WasmOS runtime abstraction                │
└───────────────────────────────────────────┘
```

VelaFlow sits beside these layers as an editor:

```text
              Component Registry
                     │
                     ▼
              Pipeline IR
             ↙           ↘
      VelaFlow          Runtime
       editor           planner
```

The visual editor MUST never become the source of execution semantics.

---

# 5. Relationship to MediaPipe

MediaPipe should be treated as an important reference architecture rather than a runtime dependency.

MediaPipe uses:

```text
packet
stream
calculator
graph
side packet
scheduler
```

Cognition will provide analogous capabilities using Component Model concepts:

```text
MediaPipe                 Cognition

Calculator       →        Component operation
Calculator graph →        Component pipeline
Packet           →        typed value/resource
Stream           →        typed stream edge
Side packet      →        configuration/resource binding
Contract         →        WIT interface
Subgraph         →        pipeline component
Executor         →        WasmOS execution policy
GPU calculator   →        implementation capability/backend
```

The critical difference is that Cognition's contract is externally visible and portable through WIT.

A MediaPipe calculator is fundamentally tied to MediaPipe's native framework.

A Cognition processing stage is a normal WebAssembly Component.

---

# 6. Generic Pipeline IR

The canonical pipeline representation MUST NOT contain Cognition-specific concepts.

Conceptually:

```text
pipeline
    metadata
    imports
    exports
    nodes
    edges
    resources
    configuration
    policies
```

Recommended Rust representation:

```rust
pub struct Pipeline {
    pub id: PipelineId,
    pub version: Version,
    pub metadata: Metadata,

    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,

    pub imports: Vec<PipelineImport>,
    pub exports: Vec<PipelineExport>,

    pub resources: Vec<ResourceBinding>,
    pub policies: PipelinePolicies,
}
```

A node:

```rust
pub struct Node {
    pub id: NodeId,

    pub component: ComponentRef,
    pub operation: OperationRef,

    pub config: ConfigMap,

    pub execution: ExecutionHints,
}
```

An edge:

```rust
pub struct Edge {
    pub source: PortRef,
    pub target: PortRef,

    pub mode: EdgeMode,
}
```

`EdgeMode` initially:

```rust
pub enum EdgeMode {
    Value,
    Stream,
    Resource,
}
```

Future extensions may include:

```text
broadcast
latest-value
bounded queue
lossy stream
window
batch
```

These MUST be added only when actual execution requirements justify them.

---

# 7. Pipeline Identity

Every pipeline SHOULD have a stable logical identifier:

```text
tegmentum:cognition/pipelines/hand-landmarks
```

and independently a content identity:

```text
sha256:<digest>
```

Logical identity answers:

> What is this pipeline?

Content identity answers:

> Which exact implementation is this?

Both are necessary.

Example:

```text
name: tegmentum:cognition/hand-landmarks
version: 1.2.0
digest: sha256:...
```

---

# 8. Component References

Pipeline nodes MUST reference immutable or resolvable components.

Supported forms:

```text
component://tegmentum/cognition/image-resize@1
component://tegmentum/cognition/nms@1
sha256:<digest>
https://...
```

The final resolved execution plan MUST replace mutable references with immutable component identities.

Example:

```text
component://tegmentum/cognition/nms@1
```

resolves to:

```text
sha256:a810...
```

This integrates naturally with Cognition's model/content-addressed distribution infrastructure.

---

# 9. WIT as the Semantic Type System

WIT MUST be the primary mechanism determining whether pipeline operations can be connected.

Example:

```wit
package tegmentum:cognition-vision@1.0.0;

interface types {
    record image {
        width: u32,
        height: u32,
        format: pixel-format,
        data: list<u8>,
    }

    enum pixel-format {
        rgb8,
        rgba8,
        gray8,
    }

    record bounding-box {
        x: f32,
        y: f32,
        width: f32,
        height: f32,
        confidence: f32,
    }
}
```

Detector:

```wit
interface detect {
    use types.{image, bounding-box};

    detect: func(
        image: borrow<image>
    ) -> list<bounding-box>;
}
```

Cropper:

```wit
interface crop {
    use types.{image, bounding-box};

    crop: func(
        image: borrow<image>,
        region: bounding-box
    ) -> image;
}
```

A compatible connection is therefore mechanically provable.

---

# 10. Semantic Types Beyond Structural WIT Types

Pure structural typing is insufficient for AI pipelines.

For example:

```text
tensor<f32>
```

does not tell us:

```text
NCHW vs NHWC
RGB vs BGR
0..1 vs -1..1
224×224 vs dynamic
batch semantics
coordinate system
```

Cognition therefore requires semantic type metadata layered above WIT.

Example:

```text
tensor:
    dtype: f32
    shape: [1, 3, 224, 224]
    layout: NCHW

semantic:
    domain: image
    color-space: RGB
    range: [0.0, 1.0]
```

This metadata MUST participate in compatibility checks.

Do not encode all of this into giant WIT type names.

WIT provides the ABI contract.

Cognition metadata provides domain semantics.

---

# 11. Compatibility Model

The compatibility engine MUST return more than a Boolean.

```rust
pub enum Compatibility {
    Direct,

    Adaptable {
        candidates: Vec<AdapterPath>,
    },

    Incompatible {
        reasons: Vec<CompatibilityError>,
    },
}
```

Future support MAY distinguish:

```text
Direct
LosslessAdapter
LossyAdapter
RuntimeChecked
Ambiguous
Incompatible
```

Example:

```text
image<RGB8,640x480>
    ↓
input requires
image<RGB8,640x480>

DIRECT
```

Example:

```text
image<RGB8,640x480>
    ↓
input requires
tensor<f32,NCHW,1x3x224x224>

ADAPTABLE
```

Possible adapter path:

```text
resize
→ normalize
→ image-to-tensor
→ transpose
```

---

# 12. No Silent Scaffolding

The system MUST NOT silently insert an adapter chain.

This is critical.

The user may request:

```text
image → model
```

and Cognition may discover:

```text
image
  ↓
resize
  ↓
normalize
  ↓
tensorize
  ↓
transpose
  ↓
model
```

The editor MAY suggest this transformation.

The user MUST explicitly accept it before it becomes part of the pipeline.

Once accepted, those adapters become ordinary visible nodes.

This avoids reproducing the opaque behavior of Transformers.js-style pipelines.

---

# 13. Adapter Registry

Adapters are normal components marked with additional registry metadata.

Example:

```text
component:
    tegmentum:cognition/image-to-tensor

capability:
    adapter

from:
    cognition:image

to:
    cognition:tensor

cost:
    cpu: low
    allocation: true

loss:
    none
```

The graph resolver can then perform path search:

```text
SourceType
    ↓
Adapter graph
    ↓
TargetType
```

Use a bounded shortest-path search.

The scoring function SHOULD consider:

```text
number of adapters
information loss
memory copies
CPU/GPU transitions
estimated latency
runtime availability
component trust
```

---

# 14. Component Registry

A component registry is required for discovery.

Registry entry:

```rust
pub struct ComponentDescriptor {
    pub id: ComponentId,
    pub version: Version,
    pub digest: Digest,

    pub wit: WorldDescriptor,

    pub operations: Vec<OperationDescriptor>,

    pub metadata: ComponentMetadata,

    pub capabilities: Vec<Capability>,

    pub implementation: ImplementationMetadata,
}
```

The registry should answer queries such as:

```text
What consumes cognition:image?

What produces cognition:bounding-box?

What can convert image → tensor?

What implementations exist for resize?

What components implement cognition:vision/detector?

What components can execute in this environment?
```

This registry powers both runtime resolution and VelaFlow autocomplete.

---

# 15. Components Versus Operations

A component can expose multiple operations.

Do not require one graph node per `.wasm` artifact.

For example:

```text
libvips component
    resize
    crop
    rotate
    colorspace
```

The visual node represents an operation:

```text
libvips::resize
```

not merely:

```text
libvips.wasm
```

The pipeline runtime can instantiate one component and route multiple operation nodes to it where appropriate.

This optimization MUST remain transparent to pipeline semantics.

---

# 16. Pipeline as Component

A completed pipeline MUST itself be exportable as a WebAssembly Component.

Example pipeline internals:

```text
detector
→ ROI
→ landmark model
→ decoder
→ tracker
```

External WIT:

```wit
interface hand-landmarks {
    detect-hands: func(
        image: borrow<image>
    ) -> list<hand>;
}
```

The consumer sees only:

```text
detect-hands(image)
```

This is fundamental.

Composition MUST be recursively nestable:

```text
component
    ↓
pipeline
    ↓
pipeline containing pipelines
```

This provides the equivalent of MediaPipe subgraphs without inventing another runtime abstraction.

---

# 17. Task Interface Layer

Cognition should define stable semantic task interfaces independently of specific model implementations.

Examples:

```text
cognition:vision/classify
cognition:vision/detect
cognition:vision/segment
cognition:vision/pose
cognition:vision/landmarks

cognition:audio/transcribe
cognition:audio/classify

cognition:text/embed
cognition:text/classify
cognition:text/generate
```

Applications SHOULD depend on task interfaces.

They SHOULD NOT depend directly on:

```text
ONNX
TFLite
LiteRT
ORT
ExecuTorch
MediaPipe
Transformers.js
```

Those are implementation details.

---

# 18. Example: Hand Landmark Pipeline

A MediaPipe-like hand pipeline might be represented as:

```text
                 ┌─────────────┐
image ──────────▶│ palm detect │
                 └──────┬──────┘
                        │ boxes
                        ▼
                 ┌─────────────┐
                 │     NMS     │
                 └──────┬──────┘
                        │
                        ▼
                 ┌─────────────┐
image ──────────▶│ ROI extract │
                 └──────┬──────┘
                        │ image
                        ▼
                 ┌─────────────┐
                 │ resize/norm │
                 └──────┬──────┘
                        │ tensor
                        ▼
                 ┌─────────────┐
                 │ landmarks   │
                 │   model     │
                 └──────┬──────┘
                        │ tensor
                        ▼
                 ┌─────────────┐
                 │   decode    │
                 └──────┬──────┘
                        │
                        ▼
                 ┌─────────────┐
                 │ coord map   │
                 └──────┬──────┘
                        │
                        ▼
                 ┌─────────────┐
                 │   tracker   │
                 └──────┬──────┘
                        ▼
                      hands
```

Nothing in this graph intrinsically requires WebGL.

---

# 19. Engine-Neutral Inference

Inference is an operation supplied by Cognition engine adapters.

Conceptually:

```text
             cognition:model
                    │
       ┌────────────┼────────────┐
       ▼            ▼            ▼
      ORT         LiteRT     ExecuTorch
       │            │            │
      ONNX       TFLite/P...     PTE
```

Pipeline semantics MUST NOT encode an engine unless explicitly constrained.

Example:

```text
model:
    logical-id: hand-landmark-v1

requirements:
    input: tensor...
    output: tensor...
```

The resolver chooses an implementation satisfying the requirements.

An optional policy can force:

```text
engine = litert
```

for benchmarking or deterministic deployment.

---

# 20. Processor Components

Processing operations should be ordinary reusable components.

Examples:

```text
image.resize
image.crop
image.normalize
image.colorspace

tensor.transpose
tensor.quantize
tensor.dequantize

vision.nms
vision.anchor-decode
vision.coordinate-transform

audio.resample
audio.window
audio.mel-spectrogram

text.tokenize
text.detokenize
```

These SHOULD preferentially reuse existing Tegmentum components where available:

```text
libvips
OpenCV
FFmpeg
Cognition tensor utilities
```

Avoid rebuilding mature primitives without reason.

---

# 21. Stateful Nodes

Media and ML pipelines often require temporal state.

Examples:

```text
object tracking
hand tracking
audio buffering
recurrent state
video stabilization
rolling windows
```

These should use Component Model resources.

Conceptually:

```wit
resource tracker {
    constructor(config: tracker-config);

    update: func(
        detections: list<detection>,
        timestamp: timestamp
    ) -> list<tracked-object>;
}
```

A graph node MAY therefore represent:

```text
function
resource instance
stream processor
```

The runtime must distinguish lifecycle semantics.

---

# 22. Execution Modes

The initial framework MUST support:

## 22.1 Request/response

```text
input
→ pipeline
→ output
```

Example:

```text
classify(image)
```

## 22.2 Stream processing

```text
frame
frame
frame
frame
  ↓
pipeline
  ↓
results
```

Example:

```text
camera → hand tracking
```

## 22.3 Stateful session

```text
session.open()
session.process(...)
session.close()
```

This is useful for:

```text
speech
tracking
video
interactive inference
```

---

# 23. Stream Representation

Do not duplicate MediaPipe's timestamp machinery prematurely.

Initial stream semantics SHOULD use:

```text
record sample<T> {
    sequence: u64,
    timestamp: option<timestamp>,
    value: T,
}
```

A timestamp is optional because not all pipelines need clock semantics.

The runtime MUST preserve ordering unless the pipeline explicitly permits reordering.

---

# 24. Synchronization

Multi-input stream nodes require synchronization policy.

Initial policies:

```text
latest
zip
timestamp
```

Meaning:

### `zip`

Consume one value from each input.

### `latest`

Execute when a triggering input arrives, using latest known values from other inputs.

### `timestamp`

Match inputs by timestamp.

Do not attempt to duplicate every MediaPipe stream handler initially.

Add policies based on demonstrated requirements.

---

# 25. Backpressure

Every streaming edge MUST have explicit queue behavior.

Defaults:

```text
capacity: 1
overflow: backpressure
```

Available policies SHOULD eventually include:

```text
backpressure
drop-oldest
drop-newest
latest-only
bounded
```

Real-time video frequently requires `latest-only`.

Otherwise a slow model can produce increasing latency while processing obsolete frames.

---

# 26. Scheduler

The scheduler belongs in WasmOS, not Cognition.

The pipeline compiler produces an execution graph:

```text
Pipeline IR
    ↓
validation
    ↓
resolution
    ↓
execution plan
    ↓
WasmOS scheduler
```

Nodes become runnable when their required inputs are available according to their synchronization policy.

The initial implementation SHOULD favor correctness and deterministic execution over exotic scheduling.

Later optimization can include:

```text
parallel independent nodes
thread affinity
engine affinity
GPU affinity
batching
pipeline fusion
copy elimination
```

---

# 27. Execution Hints Versus Semantics

The pipeline format MUST distinguish requirements from hints.

Bad:

```text
run this on GPU
```

when CPU execution is semantically valid.

Better:

```text
requirements:
    webgpu: false

preferences:
    accelerator: gpu
```

Possible fields:

```text
requirements
    capabilities

preferences
    accelerator
    latency
    throughput
    memory
    energy
```

The runtime may choose a different implementation when only a preference is specified.

---

# 28. Memory Model

Large images and tensors MUST NOT be repeatedly serialized between components.

The preferred representation should use Component Model resources representing shared or externally managed buffers.

Conceptually:

```wit
resource buffer
resource image
resource tensor
```

Operations consume borrowed resources wherever possible:

```wit
resize: func(
    image: borrow<image>,
    width: u32,
    height: u32
) -> image;
```

The implementation SHOULD preserve zero-copy or copy-on-write opportunities.

---

# 29. CPU/GPU Independence

A central reason for replacing MediaPipe-style pipelines is to separate task semantics from GPU implementation assumptions.

An operation such as:

```text
resize
```

may have:

```text
CPU/libvips implementation
CPU/OpenCV implementation
WebGPU implementation
native GPU implementation
```

These all implement the same semantic interface.

The graph should not care.

---

# 30. Capability Resolution

At pipeline startup:

```text
pipeline
    ↓
required interfaces
    ↓
available implementations
    ↓
host capabilities
    ↓
resolved execution plan
```

Example environment:

```text
browser:
    WebAssembly Components
    WebGPU
    ORT
    LiteRT

server:
    WebAssembly Components
    AVX
    ORT
```

The same logical pipeline can resolve differently.

---

# 31. Pipeline Compiler

Implement:

```text
cognition-pipeline compile
```

Compiler phases:

```text
parse
    ↓
resolve component identities
    ↓
load WIT contracts
    ↓
construct port graph
    ↓
type-check
    ↓
semantic compatibility check
    ↓
resource/lifecycle check
    ↓
cycle analysis
    ↓
capability check
    ↓
stream policy check
    ↓
execution plan generation
```

Compilation MUST fail before execution for statically detectable errors.

---

# 32. Validation Diagnostics

Diagnostics must be specific.

Bad:

```text
incompatible connection
```

Required:

```text
E1032 incompatible edge

source:
  palm-detector.boxes
  list<cognition:vision/bounding-box>

target:
  landmark-model.input
  cognition:tensor<f32>

No direct assignment exists.

Known adapter paths:
  1. roi-extract → resize → normalize → image-to-tensor
```

These diagnostics should be reusable by:

```text
CLI
VelaFlow
VS Code
CI
```

---

# 33. Pipeline Serialization

Use a deterministic canonical format.

Human-authored form may be TOML/YAML/JSON as convenient.

Canonical identity MUST use a canonical binary representation.

Recommended:

```text
pipeline source
    ↓
normalized IR
    ↓
canonical CBOR
    ↓
digest
```

This avoids hashing formatting differences.

The canonical pipeline representation MUST sort unordered fields deterministically.

---

# 34. Suggested Human-Readable Syntax

Example:

```yaml
pipeline: tegmentum:cognition/hand-landmarks
version: 1

inputs:
  image:
    type: cognition:image

outputs:
  hands:
    type: list<cognition:hand>

nodes:

  palm:
    component: tegmentum:cognition/palm-detector@1
    operation: detect

  nms:
    component: tegmentum:cognition/nms@1
    operation: filter

  roi:
    component: tegmentum:cognition/roi@1
    operation: extract

  landmarks:
    component: tegmentum:cognition/hand-landmarks-model@1
    operation: infer

edges:

  - image -> palm.image
  - palm.boxes -> nms.boxes
  - image -> roi.image
  - nms.boxes -> roi.regions
  - roi.images -> landmarks.images
  - landmarks.hands -> hands
```

This is illustrative rather than normative syntax.

The parser MUST immediately convert this representation into the typed IR.

---

# 35. Pipeline Packages

A distributable pipeline package SHOULD contain:

```text
manifest
canonical pipeline IR
WIT interfaces
component references
model references
semantic metadata
optional tests
optional example inputs
provenance/signatures
```

It SHOULD NOT necessarily embed models.

Models may remain external content-addressed objects.

Example:

```text
pipeline.wasm/component
model:
    sha256:...
```

This integrates directly with Cognition's model distribution/cache architecture.

---

# 36. Reproducibility

A pipeline can be run in two modes.

## Floating

```text
palm-detector@1
```

allows compatible updates.

## Locked

```text
palm-detector:
    digest: sha256:...
```

provides exact reproducibility.

Published pipelines SHOULD include a lock representation.

---

# 37. Model Metadata

A model is NOT a pipeline.

Model metadata should contain only facts about that model.

Example:

```text
inputs
outputs
tensor shapes
dtypes
quantization
model format
model identity
known task interfaces
```

It MAY reference recommended processors or pipelines.

It MUST NOT pretend that those processors are intrinsic to the model binary.

---

# 38. Cognition Processor Manifest

Where a model requires specific preprocessing:

```text
model:
    sha256:...

recommended-pipeline:
    tegmentum:cognition/resnet-image-classification@1
```

The pipeline explicitly contains:

```text
decode
resize
crop
normalize
tensorize
infer
softmax
label-map
```

No hidden Python-equivalent code exists outside the pipeline.

---

# 39. MediaPipe Compatibility Layer

Implement MediaPipe support incrementally.

Do NOT begin by compiling MediaPipe itself.

Instead build:

```text
mediapipe-import
```

with three levels.

## Level 1 — Known solution reimplementation

Map important MediaPipe solutions manually into Cognition pipelines.

Initial candidates:

```text
face detection
face landmarks
hand landmarks
pose landmarks
image segmentation
object detection
```

## Level 2 — Model extraction

Recognize known MediaPipe model assets and produce corresponding Cognition model descriptors.

**Shipped 2026-09-15** as `cognition import mediapipe extract <slug>
--out <dir> [--pack]` — fetches the solution's public `.task`
bundle (or raw `.tflite` for the tflite-only solutions) from
Google's `storage.googleapis.com/mediapipe-models/` bucket via
curl, and scaffolds a packable CMP source tree at `<out>/`:

```
<out>/
├── README.md            # next-steps instructions
├── cognition.toml       # valid CMP manifest, sha256-locked to fetched bytes
├── world.wit            # placeholder WIT world (a downstream WIT slice fills in)
├── pipeline.plan.json   # wasmos-compose plan-v1 skeleton (`sys:compose@1.0.0/plan-v1`)
└── models/
    └── <asset>.task     # fetched MediaPipe bundle
```

The emitted `cognition.toml` is a *valid* `CmpManifest` — the
`[package]` table carries `format = "cognition-model-package"`,
`format-version = "1"`, `name`, `namespace = "mediapipe"`,
`version = "0.0.0"`, `description`, and
`pipeline = "pipeline.plan.json"`; a single `[[capability]]`
entry names the extraction plan's would-export capability
against `pipeline:<slug>`; the `[[artifact]]` entry carries the
fetched bytes' real sha256 and size.  The `world.wit` file is a
package-only stub (a downstream WIT slice fills in the exported
interface).

**No `.wac` is emitted anywhere in the tree.**  Wac composition
is retired in favor of wasmos-compose plan-v1 per the
boring-engine-API direction; the `pipeline.plan.json` file is a
wasmos-compose plan-v1 skeleton with the extraction plan's
components (root + one `ComponentSpec` per named calculator, no
bindings, capability recorded on the root policy).  Level 3
`parse-graph --emit-plan` replaces this skeleton with a fully-
wired plan derived from a real MediaPipe `CalculatorGraphConfig`
`.pbtxt`.  Older CMPs shipping `pipeline.wac` still pack cleanly
— `CmpPackage.pipeline` accepts either shape.

`cognitionc`'s wac-walking plan builders
(`build_plan_v1{,_with}`, `emit_plan_v1_{json,cbor}{,_with}`)
are `#[deprecated]` as of cognitionc 0.16.0 (2026-09-15).  Both
consumers now prefer `<src>/pipeline.plan.json` when present:

- `cognitionc plan <src>` — passthrough (JSON emit is byte-
  identical to the file; CBOR re-serializes through
  `wasmos_compose::PlanV1::to_cbor`).
- `compose_pipeline_via_wasmos_with(src, manifest, opts)` — the
  compose seam (2026-09-16) deserializes the plan.json, runs
  the same stage-2 digest resolution + stage-3 spread expansion
  the wac walker routes through, and drives the resulting plan
  through `wasmos_compose::compose` unchanged.  Two new error
  variants — `ComposeError::PlanJsonRead` and
  `ComposeError::PlanJsonParse` — surface the plan.json-specific
  failure modes with distinct diagnostics.

Only when both consumers can't find `pipeline.plan.json` do
they fall back to the wac walker for legacy CMPs.  Removal of
the wac walker is a follow-on after downstream consumers
migrate; the deprecation attribute + passthrough is the
intermediate step.

With `--pack`, the verb chains straight into
`cognitionc::pack_dir(<out>)` and writes the resulting archive
to `<parent-of-out>/<slug>.cognition`.  One command produces a
ready-to-use `.cognition` archive:

```sh
cognition import mediapipe extract hand-landmark --out ./hand-landmark --pack
# → ./hand-landmark.cognition
```

The chained pack is byte-identical to a subsequent explicit
`cognition pack <out>` — the flag is a UX shortcut, not a
different code path.  Without `--pack` the verb still stops
short of packing so a caller can edit the manifest first.

Solutions without a staged `model_task_url` return a structured
error listing which slugs currently have URLs.  14 of the 15
catalog entries have staged URLs; the sole exception is
`llm-inference` — MediaPipe's LLM Inference API consumes
proprietary `.bin` conversions of quantized Gemma / Falcon
weights that Google distributes via Kaggle with license
acceptance, so Level 2 deliberately leaves that slot un-staged
and callers drop their own downloaded `.bin` under
`<out>/models/` after running `extract` on a sibling solution
(or authoring a hand-written CMP skeleton).

## Level 3 — Graph importer

**Shipped 2026-09-15** as `cognition import mediapipe parse-graph
<pbtxt-path> [--recursive [--search-dir <dir>]...]
[--emit-plan <out.json>]` — parses a MediaPipe
`CalculatorGraphConfig` `.pbtxt` and, when `--emit-plan` is
supplied, emits a wasmos-compose plan-v1 JSON derived from the
graph.  Hierarchical `--recursive` mode landed 2026-09-16.

Mapping (see `crates/cognition-cli/src/mediapipe_pbtxt.rs`):

- **Root component** — id derived from the pbtxt filename stem
  (kebab-lowered).
- **Per-calculator `ComponentSpec`** — one for every unique
  `calculator: "…"` name (duplicates in the graph get numbered
  suffixes), `source = "mediapipe:<CalculatorName>"`, empty
  digest.
- **`ImportBinding` per `input_stream`** — the emitter walks the
  graph's `output_stream` producers to find each input's
  provider; when no in-graph node produces the stream (i.e. it
  originates from a graph-level `input_stream`), the binding
  points at `@host`.
- **`ExplicitExport` per `graph_output_stream`** — surfaces the
  producing calculator's export through the root.

Digests are empty at this stage; a downstream slice fills them
in when real calculator .wasm bytes exist.  The resulting file
drops straight into a CMP tree as `pipeline.plan.json`
(matching the Level 2 default), so a caller can chain:

```sh
cognition import mediapipe extract hand-landmark --out hand-landmark
cognition import mediapipe parse-graph <path-to-pbtxt> \
    --emit-plan hand-landmark/pipeline.plan.json
cognitionc pack hand-landmark
```

Unknown calculators are surfaced as their raw calculator name
(not resolved against the §40 mapping); the mapping table is
consulted at composition time, not at plan-emit time.

### Recursive subgraph expansion (`--recursive`)

MediaPipe top-level graphs mostly compose *subgraphs* — each a
separate pbtxt file referenced by a calculator node.  A
non-recursive parse-graph run on a real top-level graph sees
only the subgraph references, not the leaf calculators inside
them.  Empirical resolution against the §40 mapping DB thus
stays low: 40.7% across four real graphs before recursive
support.

`--recursive` walks the subgraph tree:

- **Detection.** The resolver is authoritative (2026-09-16
  broadening): every calculator whose name matches a pbtxt in
  the search dirs — by CamelCase → snake_case filename, or by
  `type: "Name"` header index — is walked recursively.  The
  suffix heuristic (`Cpu` / `Gpu` / `Subgraph`) survives only
  as a diagnostic gate for the `SubgraphStats.unresolved`
  count.  Without this broadening, MediaPipe subgraphs whose
  names don't follow the suffix convention
  (`PalmDetectionDetectionToRoi`, `HandLandmarkModelLoader`,
  etc.) stayed as unresolved leaves on the emitted plan.
- **Search dirs.** `--search-dir <path>` names where the
  resolver looks; repeatable; defaults to the parent directory
  of the input pbtxt when no explicit dir is passed.
- **Cycles.** A depth cap of 16 + a visited-set (canonical
  paths) protect against divergent recursion.
- **Stream rewiring.** Each subgraph's declared
  `graph_input_stream` / `graph_output_stream` TAGs are matched
  against the caller's invocation TAGs, building a rename map
  `internal_name → external_name`; every inlined leaf
  calculator's stream references get rewritten so the emitted
  plan-v1's bindings resolve to the caller's namespace.
- **Unresolved refs stay as leaves.** A subgraph the resolver
  can't find keeps its original `mediapipe:<Name>` marker on
  the emitted plan; a follow-on mapping bump can resolve it.

Empirical validation against `hand_tracking_desktop_live.pbtxt`
+ its 4 subgraph siblings (2026-09-16): non-recursive parse
sees 3 top-level nodes (1 resolved, 2 subgraph refs).
Recursive parse sees **52 flat leaf-calculator nodes** with all
4 subgraphs resolved to their pbtxts; the plan-v1 emitter
dedups by calculator name into 41 unique components (15 of
which resolve through §40).  The 26 unresolved leaves are
mostly model-loader utilities, SSD-specific decoders, and loop
scaffolding — the natural next expansion targets for the §40
DB.

The recursion is a strict superset of non-recursive mode: a
graph with no subgraph references produces the same plan-v1
under both modes, so `--recursive` is safe to default on for
tooling that always wants the deepest view.

---

# 40. MediaPipe Calculator Mapping

**Shipped 2026-09-15** as
`crates/cognition-cli/src/mediapipe_mapping.rs` — a static
compatibility database wired into Level 3's `parse-graph
--emit-plan` emitter.  Each row names a MediaPipe calculator,
its kebab-case Cognition equivalent, an optional WIT capability
the resolved component satisfies, a category tag
(`preprocess` / `inference` / `decode` / `geometry` / `track` /
`audio` / `text` / `control` / `utility`), and a one-line
rationale.

```text
MediaPipe calculator
        ↓
§40 lookup ─────→ Cognition equivalent (+ optional WIT capability)
        ↓                    ↓
    (unresolved)          resolved: ComponentSpec.source
    keeps mediapipe:      becomes `cognition:<equivalent>`;
    <Name> marker         capability contributes to
                          root Policy.capabilities.
```

Every resolved calculator's capability is added to the root
`Policy.capabilities` requirement set (deduplicated).  Example
mappings shipped today (54 rows total):

```text
ImageToTensorCalculator          → cognition:image-to-tensor      [preprocess]
InferenceCalculator              → cognition:tensor-infer         [inference,
                                   cap host:tensor-runtime@1.0.0]
TensorsToDetectionsCalculator    → cognition:decode-detections    [decode]
TensorsToLandmarksCalculator     → cognition:decode-landmarks     [decode]
NonMaxSuppressionCalculator      → cognition:nms                  [geometry]
DetectionsToRectsCalculator      → cognition:detections-to-rects  [geometry]
FlowLimiterCalculator            → cognition:frame-throttle       [control]
GateCalculator                   → cognition:gate                 [control]
ConstantSidePacketCalculator     → cognition:constant-side-packet [utility]
```

## Empirical coverage on real MediaPipe graphs

Two data points:

**Non-recursive baseline** (verified 2026-09-15) against four
real top-level graphs pulled from `google-ai-edge/mediapipe` at
HEAD:

| Graph                              | Nodes | Resolved | Unresolved |
|:-----------------------------------|------:|---------:|-----------:|
| `hand_tracking_desktop_live`       |     3 |        1 |          2 |
| `hand_landmark_tracking_cpu`       |    16 |        6 |         10 |
| `face_mesh_desktop_live`           |     4 |        2 |          2 |
| `pose_tracking_cpu`                |     4 |        2 |          2 |
| **TOTAL**                          |    27 |       11 |         16 |

40.7% resolution rate.  A top-level graph mostly composes
subgraphs; only leaf calculators appearing directly at the
top-level end up in this count.

**Recursive + expanded DB** (verified 2026-09-16) against
`hand_tracking_desktop_live` with `--recursive --search-dir`
walking its 4 subgraph pbtxts and the empirical unresolved list
folded back into the mapping DB:

| Level | Subgraphs walked | Flat leaves | Resolved | Unresolved | Rate  |
|:------|-----------------:|------------:|---------:|-----------:|:-----:|
| Post-recursion, pre-DB-expansion (2026-09-16, initial)      | 4 | 41 | 15 | 26 | 36.6% |
| Post-DB-expansion (2026-09-16, empirical §40 slice)         | 4 | 41 | 28 | 13 | 68.3% |
| Post-detection-broadening (2026-09-16)                      | 8 | 43 | 30 | 13 | 69.8% |
| Post-final-§40-slice (2026-09-16, this slice)               | 8 | 43 | 32 | 11 | **74.4%** |

The current 11 remaining unresolved are **all structural**:

- **MediaPipe loop scaffolding** (8) — `BeginLoop*` / `EndLoop*`
  primitives implement per-frame iteration over collections.
  Intentionally unmapped; wasmos-compose isn't a dataflow
  scheduler at that granularity.
- **TFLite runtime plumbing** (3) — `TfLiteCustomOpResolverCalculator`,
  `ResourceProviderCalculator`, `TfLiteModelCalculator`.  All
  three are TFLite-runtime-specific resource + custom-op
  loading.  Cognition's model-loading path lives OUTSIDE the
  pipeline plan (satisfiers own it), so these have no
  meaningful plan-v1 analog.  Intentionally unmapped.

**Zero remaining mappable leaves against this validation set.**
Every calculator with a clean Cognition analog is now mapped;
every remaining unresolved is a structural case the leaf-DB
approach can't cover on its own.  This is the empirical floor
for `hand_tracking_desktop_live.pbtxt`; further coverage gains
require expanding the validation set to other MediaPipe
top-level graphs.

### Multi-graph aggregate (2026-09-16)

Extended the validation set to six top-level graphs pulled from
`google-ai-edge/mediapipe` at HEAD.  Each was parsed with
`--recursive --search-dir` against a dir containing the graph
+ every reachable subgraph pbtxt:

| Graph                              | Flat leaves | Resolved | Rate  |
|:-----------------------------------|------------:|---------:|:-----:|
| `hand_tracking_desktop_live`       |          43 |       32 | 74.4% |
| `face_mesh_desktop_live`           |          31 |       20 | 64.5% |
| `pose_tracking_cpu`                |          31 |       22 | 71.0% |
| `object_detection_desktop_live`    |          10 |        9 | 90.0% |
| `iris_tracking_cpu`                |          38 |       26 | 68.4% |
| `selfie_segmentation_cpu`          |           3 |        2 | 66.7% |
| **AGGREGATE**                      |     **156** |  **111** | **71.2%** |

Post-expansion (2026-09-16, §40 slice after multi-graph
empirical): added 11 new rows for the frequency-ranked misses
(`LandmarksToDetection`, `Recolor`, per-family Split*, TFLite-
prefix aliases, temporal smoothing, alignment / concat / label
utilities).  Total DB: 54 rows.

### Deep multi-graph validation (2026-09-16, full checkout)

Re-ran the same six graphs with the entire
`google-ai-edge/mediapipe` checkout as `--search-dir` after
teaching [`SubgraphResolver`] to walk subdirs recursively (both
the filename-convention lookup and the `type:` header index).
The deeper walk exposes subgraphs the earlier shallow search
missed:

| Graph                              | Flat leaves | Resolved | Rate  |
|:-----------------------------------|------------:|---------:|:-----:|
| `hand_tracking_desktop_live`       |          43 |       32 | 74.4% |
| `face_mesh_desktop_live`           |          35 |       26 | 74.3% |
| `pose_tracking_cpu`                |          45 |       43 | **95.6%** |
| `object_detection_desktop_live`    |          10 |        9 | 90.0% |
| `iris_tracking_cpu`                |          48 |       40 | 83.3% |
| `selfie_segmentation_cpu`          |          10 |        7 | 70.0% |
| **DEEP AGGREGATE**                 |     **191** |  **157** | **82.2%** |

35 more leaf calculators visible than the shallow-search run —
mostly in pose / iris / selfie-segmentation, whose subgraph
trees the earlier local mirror didn't fully carry.  The
aggregate resolution rate is unchanged at 71.2% (same
resolved/unresolved ratio), so the new leaves aren't
structurally different from the previous set: the §40 DB
generalizes across the deeper corpus.

Post-expansion (2026-09-16, third-round §40 slice folding the
17 clean deep-walk candidates in): DB grew from 54 → 71 rows.
Every remaining unresolved is now structural — loop scaffolding
and TFLite runtime plumbing, both intentionally unmapped.
Pose-tracking reached 95.6% (43/45), object-detection stayed at
90%, iris-tracking jumped to 83.3%.  The empirical floor for
this validation set is the loop / TFLite plumbing baseline.

### Full-corpus validation (2026-09-16, 21 graphs)

Extended to **every eligible top-level graph** under
`mediapipe/graphs/*` (desktop_live / cpu / desktop forms).  The
21-graph corpus surfaced 8 more §40 candidates on top of the
prior 18 (mostly GPU-image conversion + template-matching
features).  DB grew 54 → 71 → 89 → **97 rows**.

A parser fix (2026-09-16) unblocked `holistic_tracking_cpu`:
protobuf text-format allows commas as field separators (`,`
equivalent to newline).  Real MediaPipe pbtxts occasionally use
that shape (observed in
`modules/holistic_landmark/hand_landmarks_from_pose_cpu.pbtxt`
line 56 col 35, `calculator: "HandRecropByRoiCpu",`).

| Graph                                             | Flat leaves | Resolved | Rate  |
|:--------------------------------------------------|------------:|---------:|:-----:|
| `face_detection_desktop_live`                     |          10 |       10 | **100.0%** |
| `face_detection_full_range_desktop_live`          |          10 |       10 | **100.0%** |
| `face_detection_mobile_cpu`                       |          12 |       12 | **100.0%** |
| `face_mesh_desktop_live`                          |          35 |       26 | 74.3% |
| `face_mesh_desktop`                               |          36 |       27 | 75.0% |
| `hair_segmentation_desktop_live`                  |          10 |        8 | 80.0% |
| `hand_detection_desktop_live`                     |          12 |        9 | 75.0% |
| `hand_detection_desktop`                          |          14 |       11 | 78.6% |
| `hand_tracking_desktop_live`                      |          43 |       32 | 74.4% |
| `hand_tracking_desktop`                           |          45 |       34 | 75.6% |
| `holistic_tracking_cpu`                           |          54 |       48 | 88.9% |
| `iris_depth_cpu`                                  |          51 |       43 | 84.3% |
| `iris_tracking_cpu`                               |          48 |       40 | 83.3% |
| `objectron_desktop_cpu`                           |          36 |       30 | 83.3% |
| `object_detection_desktop_live`                   |          10 |        9 | 90.0% |
| `object_detection_mobile_cpu`                     |          12 |       11 | 91.7% |
| `pose_tracking_cpu`                               |          45 |       43 | 95.6% |
| `selfie_segmentation_cpu`                         |          10 |        7 | 70.0% |
| `template_matching_desktop`                       |          12 |       12 | **100.0%** |
| `template_matching_mobile_cpu`                    |          12 |       12 | **100.0%** |
| `object_detection_tracking_desktop_live`          |          16 |       15 | 93.8% |
| **FULL-CORPUS AGGREGATE**                         |     **533** |  **449** | **84.2%** |

**Five graphs at 100%**.  Every remaining unresolved on the
full corpus is structural (loop scaffolding + TFLite runtime
plumbing).  The empirical floor for MediaPipe as-shipped is the
loop / TFLite plumbing baseline — coverage can't climb further
without either mapping those (dishonest — no wasmos-compose
analog) or adding graphs Cognition genuinely doesn't cover
(e.g. the `youtube8m` / audio-only pipelines under
`mediapipe/graphs/tracking/*` that don't fit this pattern).

The below-average graphs surfaced a specific miss pattern —
per-family variants of already-mapped calculators, common enough
across the corpus to warrant §40 rows in a follow-on slice:

| Unresolved (frequency)                                | Note                                                |
|:------------------------------------------------------|:----------------------------------------------------|
| `LandmarksToDetectionCalculator` (3×)                 | Inverse of `DetectionsToRectsCalculator`; geometry. |
| `RecolorCalculator` (2×)                              | Image color transform; preprocess.                  |
| `TfLiteTensorsTo{Detections,Landmarks}Calculator` (2×) | Older TFLite-prefix aliases of already-mapped rows. |
| `SplitTfLiteTensorVectorCalculator` (1×)              | Same relationship to `SplitTensorVectorCalculator`. |
| `Split{DetectionVector,NormalizedLandmarkList,NormalizedRectVector}Calculator` (3×) | Per-type siblings of the classification-list split. |
| `LandmarksSmoothingCalculator`, `VisibilitySmoothingCalculator` (2×) | Temporal smoothing; track category. |
| `RecolorCalculator`, `AlignmentPointsRectsCalculator`, `ConcatenateNormalizedLandmarkListCalculator`, `MergeCalculator`, `SidePacketToStreamCalculator`, `PacketPresenceCalculator`, `DetectionLabelIdToTextCalculator`, `FromImageCalculator`, `TfLiteConverterCalculator`, `UpdateFaceLandmarksCalculator` | Assorted leaf ops; some map cleanly, some are family-specific.  |
| Subgraphs the search dir didn't carry (`FaceLandmarksModelLoader`, `IrisRendererCpu`, `PoseLandmarkModelLoader`, `SelfieSegmentationCpu`, `TensorsToPoseLandmarksAndSegmentation`, `PoseSegmentationFiltering`, etc.) | Detection heuristic still fires; would resolve if their pbtxts were passed via `--search-dir`.  Not a DB miss. |
| Loop scaffolding + TFLite runtime plumbing (~13×)     | Intentionally unmapped per the single-graph analysis.       |

Two structural observations:

1. **60.3% is a lower bound.**  A significant fraction of the
   unresolved list is subgraphs the search dir didn't include
   (recursive walker couldn't fetch them itself).  A validation
   run with a complete MediaPipe checkout in `--search-dir`
   would resolve most of those.
2. **The clean §40 candidates aren't structurally different**
   from the rows already in the DB — they're per-type variants
   (`LandmarksToDetectionCalculator`, per-family Split*
   calculators) and TFLite-prefix aliases of existing rows.
   A follow-on §40 slice adding ~8-10 rows would push the
   multi-graph aggregate toward ~70%.

### DB extension #6 (2026-09-16, 118 rows)

Follow-on slice adding **17 rows** on top of the full-corpus
findings above.  One row (`TfLiteConverterCalculator`) is
directly from the residual unresolved list — the legacy TFLite
predecessor of `ImageToTensorCalculator`, needed for older
graphs that still emit converter nodes.  The other 16 target
known-common leaf calculators found in broader MediaPipe graph
patterns beyond the 21-graph corpus:

| Row family                          | New rows                                                                                                  |
|:------------------------------------|:----------------------------------------------------------------------------------------------------------|
| Renderers                           | `FaceRendererCalculator`, `HandRendererCalculator`, `PoseRendererCalculator`, `NormalizedRectToRenderDataCalculator` |
| Per-type sibling splits             | `SplitClassificationListCalculator`, `SplitFloatVectorCalculator`, `SplitLandmarkVectorCalculator`, `SplitMatrixVectorCalculator` |
| Landmark geometry                   | `HandDetectionsToRoiFromHandLandmarksCalculator`, `LandmarksRefinementCalculator`                         |
| Preprocess                          | `TfLiteConverterCalculator`, `UpsamplingCalculator`, `YuvToImageCalculator`                                |
| Control / utility                   | `IsLandmarkListPresentCalculator`, `PacketClonerCalculator`, `ResourceProviderCalculator`                  |
| Text                                | `UniversalSentenceEncoderPreprocessorCalculator`                                                          |

Each row carries a unique `cognition_equivalent`; the DB tests
still enforce sort + name-uniqueness + equivalent-uniqueness +
known-category invariants (6/6 pass).  DB is now **118 rows**.

The 17 rows aren't measured against the 21-graph corpus in this
slice — they extend coverage into families the corpus doesn't
sample directly (top-level renderer wrappers, per-type splits
absent from a MediaPipe checkout's cached graphs).  A follow-on
empirical pass with a MediaPipe checkout under `--search-dir`
would quantify the aggregate rate.

List the complete DB with:

```sh
cognition import mediapipe mapping-list [--json]
```

Do not preserve calculator names in the native Cognition API.
They are importer metadata only; the plan carries them as the
`ComponentSpec.source` string, and downstream composition
consumes the resolved `cognition:<equivalent>` name.

## Contract

- **Resolved.** `ComponentSpec.source` is
  `"cognition:<equivalent>"`; the component id is the resolved
  equivalent (with numbered suffix on duplicate).  The mapping's
  capability, when present, joins the root `Policy.capabilities`
  set.
- **Unresolved.** `ComponentSpec.source` is
  `"mediapipe:<CalculatorName>"`; the component id is the
  kebab-cased calculator name.  A later mapping bump can
  retroactively resolve the entry — nothing about the emitted
  plan blocks that migration.

The database is intentionally conservative — MediaPipe ships
hundreds of calculators (many one-off graph glue), enumerating
them all would trade honest empty for false precision.  Adding
a row is a single edit to the const table.

---

# 41. Transformers.js Compatibility

The same architecture naturally applies to Transformers.js.

Conceptual mapping:

```text
Transformers.js Processor
    → Cognition processor pipeline

Tokenizer
    → tokenizer component

FeatureExtractor
    → preprocessing components

ORT inference
    → Cognition model execution

Postprocessor
    → Cognition postprocessing components

pipeline(task)
    → Cognition task pipeline
```

A future Hugging Face importer can inspect:

```text
config.json
preprocessor_config.json
tokenizer.json
generation_config.json
```

and produce an explicit component pipeline.

Again, importers may generate pipeline scaffolding.

Runtime execution MUST NOT depend on Transformers.js.

---

# 42. VelaFlow

VelaFlow SHOULD become the generic graph editor for Vela.

It MUST NOT be Cognition-specific.

Architecture:

```text
@xyflow/system
       ↓
   VelaFlow
       ↓
generic graph UI
       ↓
Cognition Pipeline Editor
```

xyFlow's shared `@xyflow/system` layer already exposes framework-independent graph interaction machinery and is shared by React Flow and Svelte Flow. VelaFlow should therefore be implemented as a third framework binding rather than wrapping React Flow.

---

# 43. VelaFlow Initial Scope

Milestone 1:

```text
canvas
pan
zoom
node rendering
node dragging
selection
edges
handles
connection dragging
connection validation callback
fit view
keyboard delete
serialization
```

Milestone 2:

```text
minimap
multi-selection
grouping
edge routing
undo/redo
copy/paste
keyboard navigation
```

Milestone 3:

```text
large graph virtualization
subgraphs
graph diff
collaboration hooks
```

Do not attempt to port every ReactFlow feature before Cognition can use VelaFlow.

---

# 44. Editor Abstraction

VelaFlow works with generic graph structures:

```rust
NodeView
EdgeView
PortView
```

It knows nothing about:

```text
WIT
Cognition
MediaPipe
models
inference
```

The Cognition editor supplies:

```text
Pipeline IR
    ↓
PipelineGraphProjection
    ↓
VelaFlow nodes
```

---

# 45. User-Surface Compatibility

When the user begins a connection from a port:

```text
palm-detector.boxes
list<bounding-box>
```

the editor immediately invokes:

```text
compatible_targets(source_port)
```

Rendering behavior:

```text
direct match          strongly highlighted
adapter available     secondary highlight
incompatible          dimmed
unknown               warning
```

This is essential.

Users MUST NOT have to try random connections.

---

# 46. Palette Filtering

Selecting an output port should transform the component palette.

Before:

```text
All Components
    437 entries
```

After selecting:

```text
list<bounding-box>
```

show:

```text
Compatible

Non-Max Suppression
Box Filter
ROI Extract
Tracker
Coordinate Transform

Adapters

Boxes → Regions
Boxes → Mask
```

Incompatible operations MAY remain searchable but should not dominate the palette.

---

# 47. Type-Directed Insertion

The editor SHOULD support dragging from an output into empty canvas space.

Example:

```text
drag from image output
        ↓
release
        ↓
palette automatically filtered to:
    consumes image
```

This gives the graph editor IDE-like autocomplete.

---

# 48. Adapter Suggestions

If the user attempts:

```text
image
    ↓
tensor consumer
```

VelaFlow asks the compatibility engine.

Result:

```text
No direct connection.

Available conversion paths:

1. Resize → Normalize → Tensorize
2. Tensorize → Resize Tensor

Recommended: 1
```

The user chooses.

Chosen nodes are then explicitly inserted.

---

# 49. Node Presentation

A node should expose semantic ports clearly.

Example:

```text
┌────────────────────────────┐
│ Hand Landmark Model        │
│                            │
│ image          landmarks   │
│   ●──────────────────────● │
│                            │
│ Engine: Auto               │
│ Model: hand-landmark-v1    │
└────────────────────────────┘
```

Configuration values should not become graph ports unless they are actually data dependencies.

---

# 50. Configuration Versus Inputs

Distinguish:

```text
data input
configuration
resource
```

Example resize:

```text
image      = data input
width      = configuration or input
height     = configuration or input
allocator  = resource
```

A configuration parameter MAY be promoted to a dynamic input.

This should be explicit.

---

# 51. Pipeline Inspector

The editor should provide an inspector containing:

```text
selected component identity
version
digest
WIT operation
input/output types
semantic metadata
configuration
runtime implementation
estimated cost
documentation
provenance
```

This makes pipeline behavior inspectable rather than magical.

---

# 52. Execution Visualization

VelaFlow SHOULD eventually support live graph execution visualization.

Per-node state:

```text
idle
waiting
running
complete
error
```

Metrics:

```text
invocations
latency
queue depth
bytes read
bytes written
memory
engine
accelerator
```

For streaming pipelines, graph visualization becomes an important profiler.

---

# 53. Pipeline Profiling

The runtime MUST expose telemetry events:

```rust
NodeStarted
NodeCompleted
NodeFailed
QueueDepthChanged
BufferTransferred
AdapterInvoked
ModelLoaded
ModelCacheHit
ModelCacheMiss
```

Tracing SHOULD integrate with existing WasmOS telemetry.

---

# 54. Optimization

Do not optimize by changing logical semantics.

The compiler may transform:

```text
resize
→ normalize
→ tensorize
```

into a fused implementation only when:

```text
observable behavior is equivalent
```

The logical graph remains inspectable.

The execution plan may differ from the logical graph.

Therefore keep both:

```text
LogicalPipeline
ResolvedPipeline
ExecutionPlan
```

---

# 55. Execution Plan

Example:

```rust
pub struct ExecutionPlan {
    pub pipeline_digest: Digest,
    pub nodes: Vec<ResolvedNode>,
    pub channels: Vec<ResolvedChannel>,
    pub resources: Vec<ResolvedResource>,
    pub schedule: SchedulePlan,
}
```

A `ResolvedNode` contains:

```text
logical node id
component digest
implementation choice
runtime target
resource bindings
execution properties
```

---

# 56. Security Model

The pipeline MUST inherit WasmOS capability security.

A component may only access capabilities explicitly granted.

Examples:

```text
camera
filesystem
network
GPU
model cache
clock
```

A hand detector does not implicitly receive network access because some dependency happens to request it.

Pipeline compilation SHOULD aggregate required capabilities:

```text
pipeline requires:
    camera.read
    gpu.compute
```

This can be shown to users before execution.

---

# 57. Trust and Provenance

Registry entries SHOULD support:

```text
publisher
signature
component digest
source provenance
build provenance
tested status
```

This aligns with Cognition's requirement that distributed models/components can be verified and known to work.

Pipeline resolution MAY be configured:

```text
allow:
    tegmentum-signed
    trusted-publisher

deny:
    unsigned
```

---

# 58. Model Cache Integration

Model nodes should refer to immutable model assets.

The runtime performs:

```text
resolve hash
    ↓
check local cache
    ↓
retrieve if missing
    ↓
verify digest
    ↓
map/read
    ↓
instantiate engine
```

Pipeline code should never concern itself with transport.

This integrates with Cognition's distributed model caching architecture.

---

# 59. Generic Use Outside Cognition

The pipeline engine MUST remain capable of expressing:

```text
PDF
→ MuPDF
→ image
→ OCR
→ language detect
→ index
```

```text
DICOMweb
→ decode
→ normalize
→ segmentation
→ VTK
→ mesh
```

```text
FHIR event
→ terminology
→ CQL
→ CDS
```

```text
HTTP
→ auth
→ validate
→ transform
→ SQL
```

This is why the core belongs closer to WasmOS than Cognition.

---

# 60. Ownership Boundary

Recommended ownership:

## WasmOS

Owns:

```text
generic pipeline IR
component graph
runtime
scheduler
resource wiring
stream channels
component lifecycle
execution plan
capability enforcement
```

## Cognition

Owns:

```text
AI task interfaces
tensor/image/audio semantic types
model components
inference components
processors
ML adapters
MediaPipe import
Transformers.js import
standard AI pipelines
```

## Vela/VelaFlow

Owns:

```text
generic node editor
graph visualization
interaction system
pipeline editor presentation
```

This prevents Cognition from becoming another monolithic AI framework.

---

# 61. Proposed Rust Crates

Suggested layout:

```text
wasmos-pipeline-ir
wasmos-pipeline-validate
wasmos-pipeline-resolve
wasmos-pipeline-runtime

cognition-types
cognition-model
cognition-processors
cognition-registry
cognition-pipelines
cognition-mediapipe-import

velaflow
cognition-velaflow
```

Avoid putting all functionality into a single `cognition` crate.

---

# 62. CLI

Initial commands:

```text
cognition pipeline inspect <pipeline>
cognition pipeline validate <pipeline>
cognition pipeline resolve <pipeline>
cognition pipeline run <pipeline>
cognition pipeline graph <pipeline>
cognition pipeline lock <pipeline>
```

Component discovery:

```text
cognition component inspect <component>
cognition component consumers <type>
cognition component producers <type>
cognition component adapters <from> <to>
```

MediaPipe:

```text
cognition import mediapipe <graph-or-task>
```

Later:

```text
cognition import huggingface <repo>
```

---

# 63. Testing

Every pipeline SHOULD support embedded or adjacent tests.

Example:

```text
tests/
    palm-input.png
    expected.json
```

Test definition:

```text
input:
    image: palm-input.png

assert:
    hands.count: 1
    hands[0].landmarks.count: 21
```

Pipeline tests SHOULD be runnable without VelaFlow.

---

# 64. Component Conformance Tests

Interfaces such as:

```text
cognition:vision/nms
```

should have reusable conformance suites.

Any implementation:

```text
Rust CPU
OpenCV
WebGPU
vendor implementation
```

must pass the same semantic tests.

This makes implementation substitution safe.

---

# 65. Determinism

Components SHOULD declare determinism characteristics:

```text
deterministic
numerically-variable
nondeterministic
stateful
```

A pipeline can then report whether exact replay is expected.

Do not falsely promise bitwise equality across inference engines or GPU hardware.

---

# 66. Performance Requirements

This framework must not introduce a heavy abstraction tax.

Targets:

```text
graph dispatch overhead:
    negligible relative to component operation

unnecessary serialization:
    zero

unnecessary buffer copies:
    zero where resource passing permits

startup:
    compile/resolve once, execute many

hot path:
    no JSON
    no JS object routing
```

The runtime MUST NOT reproduce Node-RED's `msg`-object model internally.

---

# 67. Browser Execution

Browser architecture:

```text
Vela app
   ↓
WasmOS runtime
   ↓
pipeline execution plan
   ↓
Wasm components
   ↓
Web APIs / WebGPU where granted
```

JavaScript should only provide unavoidable browser host integration.

Pipeline orchestration remains in Wasm/WasmOS.

---

# 68. VelaFlow Architecture

Implement VelaFlow against `@xyflow/system`.

Target:

```text
@xyflow/system
    geometry
    pan/zoom
    dragging
    handles
    edge paths
    minimap utilities
         ↓
Vela binding
         ↓
VelaFlow
```

Do NOT wrap ReactFlow.

Do NOT require React.

Do NOT expose Svelte semantics.

VelaFlow should look native to Vela.

---

# 69. xyFlow Contingency

Before deep implementation, perform a focused spike.

Acceptance criteria:

1. render Vela nodes;
2. pan/zoom using xyFlow system primitives;
3. drag nodes;
4. connect two handles;
5. custom connection validation;
6. custom edges;
7. no React dependency;
8. no Svelte runtime dependency.

If this succeeds, proceed with xyFlow.

If core xyFlow assumptions prevent a clean Vela binding, evaluate Rete.js as fallback.

Do not carry both indefinitely.

---

# 70. MVP

The first useful MVP should implement one complete vision pipeline.

Recommended:

```text
image
→ resize
→ normalize
→ ORT/LiteRT model
→ decode
→ typed result
```

Then implement:

```text
palm detection
→ ROI
→ hand landmarks
```

This exercises:

```text
multi-stage model execution
typed intermediate values
image processing
tensor processing
model dispatch
postprocessing
graph visualization
```

It is therefore a better architectural proof than image classification alone.

---

# 71. Implementation Phases

## Phase 0 — xyFlow/VelaFlow feasibility

Deliver:

```text
VelaFlow spike
@xyflow/system integration
custom nodes
custom handles
connection validation
```

Exit criterion:

Vela can provide a native xyFlow graph editor without React/Svelte runtime dependency.

---

## Phase 1 — Generic Pipeline IR

Deliver:

```text
node model
port model
edge model
pipeline imports/exports
component references
canonical serialization
graph validation
```

No ML concepts.

---

## Phase 2 — WIT Introspection

Deliver:

```text
component → operation descriptors
input/output extraction
resource types
registry descriptors
```

A component can automatically become an inspectable pipeline node.

---

## Phase 3 — Type Compatibility

Deliver:

```text
direct WIT compatibility
semantic metadata
diagnostics
compatible target search
```

VelaFlow uses this to guide connections.

---

## Phase 4 — Runtime

Deliver:

```text
instantiate components
wire value edges
execute DAG
pipeline imports/exports
basic resource lifecycle
```

Start with non-streaming DAGs.

---

## Phase 5 — Cognition Types

Deliver standardized:

```text
image
tensor
bounding-box
detection
landmark
classification
audio
text
```

Prefer resources for large values.

---

## Phase 6 — Cognition Processors

Deliver:

```text
resize
crop
normalize
tensor conversion
transpose
NMS
coordinate mapping
```

Reuse libvips/OpenCV components where appropriate.

---

## Phase 7 — Model Execution

Connect:

```text
ORT
LiteRT
ExecuTorch
TVM
```

through Cognition's runtime abstraction.

Pipeline execution MUST remain engine-independent.

---

## Phase 8 — Hand Landmark Reference Pipeline

Implement a MediaPipe-equivalent hand pipeline.

Required:

```text
palm detector
NMS
ROI
landmark model
decode
coordinate mapping
```

Tracking can follow.

Success criterion:

Equivalent useful task without MediaPipe/WebGL dependency.

---

## Phase 9 — Streaming

Add:

```text
stream edges
backpressure
timestamp metadata
latest-only
stateful resources
```

Then add hand tracking.

---

## Phase 10 — Editor Intelligence

Deliver:

```text
palette filtering
compatible-target highlighting
adapter discovery
adapter insertion
pipeline diagnostics
live execution visualization
```

---

## Phase 11 — MediaPipe Import

Implement mappings for known calculators/tasks.

Do not attempt universal translation initially.

---

# 72. Required APIs

Core validation API:

```rust
pub trait PipelineValidator {
    fn validate(
        &self,
        pipeline: &Pipeline,
        registry: &ComponentRegistry,
    ) -> ValidationReport;
}
```

Compatibility:

```rust
pub trait CompatibilityResolver {
    fn compatibility(
        &self,
        source: &PortDescriptor,
        target: &PortDescriptor,
    ) -> Compatibility;
}
```

Discovery:

```rust
pub trait ComponentRegistry {
    fn consumers(
        &self,
        ty: &SemanticType,
    ) -> Vec<OperationDescriptor>;

    fn producers(
        &self,
        ty: &SemanticType,
    ) -> Vec<OperationDescriptor>;

    fn adapters(
        &self,
        source: &SemanticType,
        target: &SemanticType,
    ) -> Vec<AdapterPath>;
}
```

Runtime:

```rust
pub trait PipelineRuntime {
    async fn instantiate(
        &self,
        pipeline: &ResolvedPipeline,
    ) -> Result<PipelineInstance>;
}
```

---

# 73. Graph Cycles

Initial static pipelines SHOULD default to DAGs.

Cycles must only be permitted through explicitly stateful or feedback-aware constructs.

Reject:

```text
A → B → A
```

unless a node or edge explicitly breaks immediate evaluation semantics.

This avoids scheduler ambiguity.

---

# 74. Error Model

Errors must preserve graph context.

Example:

```text
PipelineError {
    pipeline,
    node,
    component,
    operation,
    port,
    cause,
}
```

A model failure should therefore report:

```text
hand-landmarks.landmark-model:
    operation infer failed

engine:
    LiteRT

cause:
    input tensor shape mismatch

expected:
    [1,224,224,3]

received:
    [1,256,256,3]
```

---

# 75. Developer Experience

A developer should eventually be able to write:

```rust
let pipeline = cognition::pipeline("hand-landmarks")?;

let hands = pipeline
    .call("detect-hands", image)
    .await?;
```

and optionally inspect:

```text
pipeline.graph()
pipeline.components()
pipeline.models()
pipeline.execution_plan()
pipeline.digest()
```

The simple API and explicit machinery are not contradictory.

The machinery should be inspectable without being mandatory knowledge.

---

# 76. Design Principle: Progressive Disclosure

The framework should support three levels.

### Level 1 — Task user

```text
transcribe(audio)
detect_hands(image)
```

### Level 2 — Pipeline user

```text
open pipeline
change model
change threshold
replace processor
```

### Level 3 — Component author

```text
implement WIT interface
publish component
declare semantic metadata
```

This avoids both extremes:

```text
everything is magic
```

and:

```text
everyone must understand the entire runtime
```

---

# 77. Design Principle: Semantic Interfaces First

Prefer:

```text
detect-hands(image) -> hands
```

over:

```text
run(model, tensor) -> tensor
```

at application boundaries.

Tensor interfaces remain available internally.

Application-facing APIs should express domain intent.

---

# 78. Design Principle: Explicit Internal Composition

Convenient external APIs MUST NOT imply opaque internals.

The user may call:

```text
detect-hands()
```

while being able to inspect:

```text
palm detector
NMS
ROI
landmark inference
coordinate mapping
tracker
```

This is the major philosophical difference from much of the current AI deployment ecosystem.

---

# 79. Design Principle: Components Are the Unit of Reuse

Do not implement framework-specific plugin systems for:

```text
preprocessor
calculator
operator
processor
transform
```

unless semantic distinction requires it.

They are all components exposing typed operations.

Metadata may categorize them for discovery.

---

# 80. Design Principle: Frameworks Become Import Sources

The long-term position should be:

```text
MediaPipe
Transformers.js
Hugging Face pipelines
other pipeline systems
        ↓
import/translate
        ↓
Cognition Component Pipeline
```

Cognition should not become another incompatible framework silo.

It should provide a common component representation beneath these concepts.

---

# 81. Definition of Done for Initial Release

The first release is complete when all of the following are true:

1. A generic pipeline can be serialized and hashed.
2. Components are introspected from WIT.
3. Ports are generated from component interfaces.
4. Invalid connections are rejected statically.
5. VelaFlow displays the graph.
6. Selecting a port highlights legal connections.
7. The palette filters compatible operations.
8. An adapter chain can be suggested.
9. Adapters are inserted explicitly.
10. WasmOS executes the graph.
11. At least ORT and LiteRT model nodes work.
12. A hand-landmark pipeline runs without MediaPipe.
13. The same pipeline works without WebGL.
14. The task can be packaged behind a simple WIT interface.
15. The packaged task can itself be inserted as a node in another pipeline.
16. Execution can be inspected and profiled.

---

# 82. Architectural Outcome

The final abstraction is not:

```text
Cognition clone of MediaPipe
```

and not:

```text
Cognition clone of Transformers.js
```

It is:

```text
             WebAssembly Component
                Pipeline System
                     │
       ┌─────────────┼──────────────┐
       │             │              │
   Cognition       WasmOS        other domains
       │
       ├── MediaPipe-like vision
       ├── Transformers-like NLP
       ├── audio
       ├── multimodal
       └── arbitrary AI workflows
```

The user-facing graph editor is:

```text
             VelaFlow
                │
      typed component graph
                │
       WIT compatibility
                │
     component discovery
                │
       execution planning
                │
             WasmOS
```

The important abstraction boundary is therefore:

> **WasmOS owns generic typed component pipelines. Cognition supplies AI semantics and reusable AI pipeline components. VelaFlow provides the visual programming environment.**

That gives Tegmentum a MediaPipe-equivalent capability without inheriting MediaPipe's C++ graph runtime, JavaScript bindings, or GPU assumptions, while simultaneously solving the same architectural problem encountered in Transformers.js.

Most importantly, it converts what is currently framework-specific scaffolding into inspectable, reusable, typed WebAssembly Components.
