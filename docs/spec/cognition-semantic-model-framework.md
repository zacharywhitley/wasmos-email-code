# Tegmentum Cognition Semantic Model Framework

## Detailed Design and Implementation Specification

- **Status:** Proposed / queued design work (not yet started)
- **Filed:** 2026-08-29
- **Scope:** High-level semantic model execution, model packaging,
  pipeline composition, Hugging Face/Transformers interoperability
- **Primary implementation language:** Rust
- **Primary ABI:** WebAssembly Component Model / WIT
- **Target environments:** WasmOS, browser, native host, Node.js,
  server, embedded-capable runtimes
- **Companion specs:**
  - [`cognition-tri.md`](./cognition-tri.md) — the TRI + 8-phase
    capability/pipeline/resolver/lockfile/distribution architecture
    this framework sits atop
  - [`cognition-component-pipeline-framework.md`](./cognition-component-pipeline-framework.md)
    — the sister spec (sibling layer): generic typed component pipeline
    framework this AI-focused framework builds on. Read together with
    that spec to see the full layering.
- **First worked capability example:** OCR — `wit/spec/ocr.wit` +
  `xet-wasm/crates/cognition-capability::ocr` +
  `cognition/crates/cognition-ocr-tesseract` (27 tests, real
  libtesseract 5.5.3, golden-image + registry-dispatch + real-text
  suites)

---

## 0. Relationship to existing shipped architecture

This framework sits atop the 8-phase TRI architecture from
`cognition-tri.md`. Substantial parts of what §82 lists as phases 0-3
are already shipped; the remaining phases 4-8 are new work. Explicit
mapping:

| Section | Status | Notes |
|---|---|---|
| §5 conceptual model (Artifact / Processor / Postprocessor / Pipeline / Capability) | **Shipped** | `cognition-manifest::ArtifactRecord`, `cognition-pipeline::{TypeTag, StageSpec, Pipeline}`, `cognition-id::capability` |
| §7 semantic capability interfaces | **Shipped for 5 initial + OCR** | `wit/spec/{transcribe,recognize,embed,classify,detect,ocr}.wit` + `cognition-capability::{transcribe,recognize,embed,classify,detect,ocr}` |
| §8 core types (tensor / audio / buffer) | **Shipped 2026-09-15** | `wit/spec/cognition-types.wit` — `tegmentum:cognition-types@0.1.0` — declares the §8 `tensor` interface (scalar-type enum, shape record, opaque tensor resource with dtype/shape/element-count/raw-bytes) and adds §46's mid-term resource forms alongside the §8 record: `audio` (sample-format enum + `audio-frame` record + `audio` resource with sample-rate / channels / format / frame-count / as-f32 accessors) and `buffer` (generic byte handle with length / content-type / raw-bytes / slice — the concrete WIT surface `PipelineEdgeState::mode = EdgeMode::Resource` in `cognition_continuity::pipeline` points at). Image resource stays in `wasmos:image@0.1.0` and is imported when the image path is in scope, not duplicated here. `wasm-tools component wit` parses cleanly. |
| §11 Cognition Model Package (CMP) | **Shipped** | Directory layout + `.cognition` single-file archive + manifest TOML schema formalized in `docs/spec/cognition-model-package-format.md`. Packaging tool LIVE at `xet-wasm/crates/cognitionc/` — seven verbs (`pack` / `verify` / `inspect` / `lock` / `unpack` / `import-hf` / `explain`) each with structured JSON output (`--format json`) + committed JSON Schema + `.d.ts` per report. Composition through `wasmos-compose` (wasmos-normative `sys:compose/emit`) landed 2026-09; wasmtime-handoff continuity binary bundling landed via `--continuity-server-binary`. Full docs at `crates/cognitionc/docs/`. |
| §12 manifest | **Shipped** | `cognition-manifest`; CMP-specific fields (`[[capability]]`, `[dependencies]`, `[[artifact]]`) covered by the §11 companion spec |
| §13 pipeline description | **Design landed 2026-09-01 — WIT world + composition; wac is transitional, wasmos `sys-compose` is target (see 2026-09-05 amendment)** | See `docs/spec/cognition-package-composition.md`. The earlier `.cog` BNF draft was retired after reassessment: every construct had a `wac` equivalent, and the composed lanes in this workspace already use `wac plug` throughout. Long-term target is wasmos's `sys-compose::emit` runtime service (`~/git/wasmos/wit/deps/sys-compose/`); `wac` stays as build-time tooling for compositions outside the wasmos abstraction path |
| §14 Graph IR | **Shipped (flat form)** | `cognition_pipeline::{Pipeline, ResolvedStage}` + `cognition_runtime::plan::{ExecutionPlan, PlanStage}` |
| §15 `cognitionc` compiler | **Fully shipped 2026-09-15 — sys-compose migration end-to-end** | Was: parser + resolver + type-checker + IR emitter. Now: packaging tool that resolves TRI deps, invokes `wac`, computes digests, emits `.cognition` archive. wac does the parse + type-check + graph build. **Sys-compose migration**: three-stage cognitionc plan + wasmos handler, all SHIPPED. **Stage 1** — `cognitionc plan <src>` emits plan-v1 as canonical JSON. **Stage 2** — `PlanBuildOptions` threads `CmpManifest` + `ArtifactResolver` through `build_plan_v1_with` so component-spec digests carry real sha256s (local-path values → read + sha256; `teg:@sha256:...` or `xet://.../<hex>` → shortcut). **Stage 3** — `to_cbor` / `emit_plan_v1_cbor` / `emit_plan_v1_cbor_with` produce canonical CBOR bytes matching the wasmos `sys-compose::plan.serialize` wire shape; CLI: `cognitionc plan --format cbor [--resolve-digests] [--xet-store <dir>]`. **Stage 4 (wasmos-side, verified 2026-09-15)** — `wasmos-compose-host` at `~/git/wasmos/crates/wasmos-compose-host/` implements `sys:compose/emit@1.0.0`: `HostSysComposeEmit::{compose, get_artifact, check_cache}` translate the WIT surface into native calls against `wasmos_compose::compose`, key composed artifacts by both content-digest and emit-key, and expose `install_full_sys_compose_surface` + `install_sys_compose_with_defaults` bundlers.  End-to-end WIT dispatch tested via `runner_via_v48.rs`. Migration complete. cognitionc source lives at `~/git/xet-wasm/crates/cognitionc/src/plan_v1.rs`. |
| §17 learned model components | **Shipped** | `cognition_runtime::Engine` trait + 4 concrete adapters (ORT/LiteRT/TVM/ExecuTorch) |
| §18 runtime adapter (`trait Runtime`) | **Shipped** | `cognition_runtime::{Engine, Registry}` |
| §21 capability resolution | **Shipped** | `cognition_resolver::CapabilityResolver` + `ResolveConstraints` |
| §22 model identity (`cognition://…@sha256:`) | **Shipped as `teg:` + `cognition://` alias** | TRI system in `cognition-id`; `impl FromStr for ResourceId` accepts BOTH `teg:<kind>/<ns>/<name>[@<rev>]` and the `cognition://<ns>/<name>[@<rev>]` external alias (§22-listed as a model-identity syntax; the alias implies `kind = model`). Display uses the canonical `teg:` form. Test coverage at `cognition-id/src/lib.rs::tests::cognition_alias_maps_to_teg_model_form`. |
| §23 package lockfile | **Shipped** | `cognition-lockfile` |
| §24 canonicalization | **Shipped** | Manifest CBOR canonical form + TRI canonicalization per `cognition-tri.md` §48 |
| §26-§28 test vectors + verification records + tested registry | **Shipped through slice 8e (2026-09-05)** | Slice 8a (schema + validator + verify-vectors CLI), 8b (VerifyRunner + RunnerRegistry + MockCapabilityRunner + RunReport in `crates/cognition-verify/`), 8c (Speech/Transcribe/Embed/TextGeneration runners via dynamic Val surface), 8d (NativeTextGenerationRunner in `crates/cognition-verify-native/` with wasi + host:llama-runtime pre-wired), 8e (NativeSpeechRunner + NativeTranscribeRunner + NativeEmbedRunner sharing one ResourceTable with host:onnx-runtime + host:llama-runtime). Slice 8f queues the fatter sibling registering all five engine lanes. |
| §29-§32 Hugging Face importer | **Shipped** | `cognitionc import-hf` + `cognitionc fetch-hf` in `xet-wasm/crates/cognitionc`; 4 architecture templates (Whisper, BERT, DistilBERT/RoBERTa/MPNet/XLM-RoBERTa/MiniLM, LLaMA/Mistral) covering 9 auto-detectable HF model_type values; end-to-end from any of ~500k HF repos to a verifiable `.cognition` archive in 4 commands (or 1 via `cognitionc pipeline`). |
| §33 Transformers.js compatibility API | **Shipped (slice 10a/10b, 2026-09-01/09-05)** | `pipeline(task, model, options)` in `packages/cognition/src/pipeline.mjs`; `TASK_ADAPTERS` for all 7 task slugs; `WasmosBrowserInvoker` + `JcoInvoker` + `MockInvoker` in `packages/cognition/src/{invoker,adapters}.mjs`.  Per-CMP router wiring stays caller-side (matches `web/src/runtime/*.js` pattern). |
| §36-§40 processor / generation frameworks | **Shipped in `cognition-llm`; separate component extraction deferred (2026-09-06)** | WIT for pre/post at `wit/spec/pre.wit`, `post.wit`. Generation framework (samplers, KV-cache manager, autoregressive loop, stream decoder) shipped INSIDE `cognition-llm` + concrete adapters (`cognition-{ggml,tvm,ort,remote}-llm-adapter`) rather than as separate reusable components — KV cache in llama-cpp / TVM / ORT adapters, `FsPrefixCache` + `session_cache` helpers, sampler chain (temperature / top-k / top-p / gbnf grammar), chat templates all live in-adapter. Extracting each into a standalone component (KV-cache component, sampler component) is a follow-on when a second engine family calls for it. Tokenizer work is NOT in cognition — it belongs to stringcheese via `stringcheese-tokenizer-hf` + `stringcheese-tokenizer-component-hf-source`. §37 is a pointer, not a to-do. |
| §43 static composition | **Shipped via `wac plug`** | Component linker landed as `wac plug` throughout `scripts/compose.sh` + `web/scripts/build-*-adopt.mjs` recipes: every `embed.composed.wasm` / `embed-e5.composed.wasm` / `gliner.composed.wasm` / `inflect.composed.wasm` / `text-generation.t5.composed.wasm` / `piper.static-table.wasm` is a prelinked artifact whose outer surface is `host:onnx-runtime` + `wasi:*` (or the equivalent per workload).  `cognitionc pipeline` composes on top of `wac` for `.cognition` archives.  Long-term target `sys-compose::emit` from wasmos is the runtime version; `wac` stays as build-time tooling. |
| §49 inspection API | **Shipped** | `cognition inspect` + `cognition plan` + `cognition explain` in `xet-wasm/crates/cognition-cli/src/main.rs`.  `explain <manifest> <capability>` reports whether the manifest declares the named capability, lists the candidate artifacts (with `--winner` narrowing to just the resolver-picked winner), and prints the runtime-match / precision-hint rationale.  Distinct from `plan` (single-artifact synthesis off the first artifact) — `explain` scopes to a caller-named capability and enumerates every candidate. |
| §51-§52 security / capabilities | **Runtime enforcement shipped 2026-09-15** | WebAssembly component sandboxing inherited from WasmOS. Capability declarations now enforced at the pipeline runtime via `cognition_llm::stage_capabilities` — `StageCapabilityView::for_stage(&map, i)` wraps one stage's `SerializedPermissionSet` (from the `stage_permissions` rail already used by `tool_permissions`); `view.allows(&CapabilityRequest::{FilesystemOpen, NetworkConnect, Gpu, EnvVar, Stdio})` returns Allow/Deny. Filesystem grants carry component-wise path prefixes plus a `FilesystemMode` (Read / Write / ReadWrite) with a proper widening matrix — `read-write` satisfies both `read` and `write` requests; a bare `read` grant does not satisfy `write`. Network grants match host exactly with port-less grants matching any port. `StageCapabilityView::violation(&req)` returns structured `CapabilityViolation` diagnostics on the sad path. Deliberately layered next to `tool_permissions` (not on top) — tool grants and OS capability grants stay their own rails on the same wire. 12 unit tests. Manifest surface bump in downstream `cognition-manifest` (xet-wasm) is the follow-on landing. |
| §53-§54 cache / distributed storage | **Shipped** | `cognition-store` + `cognition-distribution` + Xet provider |
| §55-§57 browser / Rust / WIT guest APIs | **Shipped 2026-09-14** | §55 browser API — `cognition.load(ref, options)` + `Model` class at `packages/cognition/src/model.mjs` with shortcut methods (`transcribe / embed / chat / synthesize / classify / detect / recognize / phonemize / generate`); accepts a Cmp handle, URL, ArrayBuffer, or bare identifier (via caller-supplied `resolveIdentifier`); throws `CapabilityUnavailableError` when the CMP doesn't declare a capability. §56 Rust API — already shipped via `cognition-llm` ergonomic wrappers + `cognition-web` non-LLM crates. §57 WIT guest — WIT tree at `wit/spec/` binds under `tegmentum:cognition-*` per §6; guest components import the capability packages directly. 17 new model.test.mjs cases; full 144-test package suite green. |
| §66 shared graph infra with MediaPipe-like | **Zero-copy edge plumbing shipped 2026-09-15** | Pipeline runtime already generic; §46 zero-copy path now carried on the runtime `PipelineEdgeState` via a new `EdgeMode { Value, Stream, Resource }` enum (component-pipeline-framework §6). `PipelineEdgeState::resource(from, to, handle_ids)` marks the edge as zero-copy — `buffered` entries carry handle identifiers rather than payload bytes; `PipelineEdgeState::stream(...)` marks the WASI-style incremental path (§47); `PipelineEdgeState::value(...)` is the pre-§66 default. `is_zero_copy()` helper for runtime dispatch. Field is `#[serde(default)]` + `skip_serializing_if = EdgeMode::is_default` so pre-§66 snapshots round-trip byte-identically (verified by the new `edge_mode_defaults_to_value_for_back_compat` and `value_edge_serializes_without_mode_field` tests). Zero-copy mode is explicit on the wire — omitting it defaults to value-mode, avoiding the failure where a stripped `mode` field silently copies payloads. 5 new unit tests (21 pipeline tests total). |
| §67 crate layout | **Shipped as different names — 56 cognition-* crates and growing** | The original spec's naming (cognition-id, -runtime, -capability, -pipeline, -resolver, -lockfile, -distribution, -distribution-providers, -engine-adapters, -cli) coalesce cleanly per `cognition-tri.md` §A amendment. Since then the workspace has grown to ~56 `cognition-*` crates covering engine adapters (ggml/ort/tvm/litert/executorch/openvino), LLM runtime (cognition-llm + phase-adapter siblings), continuity substrate (cognition-continuity + cognition-continuity-cli), tokenizers, capability runners (embed / gliner / t5 / vit), and satisfiers per engine. `cargo tree -p cognition-cli` gives the live topology. |
| §75-§77 versioning | **Shipped for TRI + WIT** | `cognition:transcribe@1.0.0` + capability TRIs stable; package format still to formalize |
| §80-§81 LSP + graph visualization | **Overlays + emitter fully shipped 2026-09-15** | The `.cog` LSP is obsolete — WIT + wac have their own tooling. Overlay renders wasmos `sys-compose::plan-v1` records; the emitter that produces the xyflow-shape JSON overlay lives at `xet-wasm/crates/cognitionc/src/graph.rs::emit_xyflow_json_from_plan(&PlanV1)` (xet-wasm `53b93cd`, 2026-09-14). Same `cognitionc-graph/xyflow/1.0` schema the WAC-AST emitter uses, so `web/src/PipelineGraphPanel.jsx` renders either source without branching. **Cognition-flavored overlays landed 2026-09-15**: additive optional fields `node.data.cmp = { capabilities, artifact_digest, metadata }` and `edge.cmp = { resolver_choice, candidates }` on the same `1.0` schema (older fixtures render unchanged). Panel gained a three-mode CMP lens (off / badges / full), a click-through side inspector, a blue accent stripe on any CMP-carrying node, and edge annotation for resolver-chosen imports (solid stroke, dashed when multiple candidates were considered). Fixture at `web/public/wasi-stack.xyflow.json` updated to demo the full surface. **Emitter-side population landed same day** (xet-wasm `c124783`): `PlanV1` → xyflow projection surfaces the artifact digest (sha256:<hex>) per component, source URI in metadata, plan-wide policy rollup (capabilities as `<level>:<name>`, determinism, tenant, linkage) on the root, and edge resolver_choice from `ImportBinding.export_name` / `rename`. 5 new emitter tests + the panel's 12+ tests keep the shape honest. |

### What this framework adds beyond the current architecture

1. **`.cog` pipeline source language + `cognitionc` compiler** (§13-§15)
   — a source-level DSL that lowers to the shipped Graph IR
2. **HuggingFace importer** (§29-§32) — architecture-detecting
   converter that produces `cognition://` packages from HF repos
3. **Transformers.js compatibility facade** (§33) — JavaScript
   `pipeline("task", model)` on top of the Rust core
4. **Generation framework** (§38-§40) — reusable components:
   samplers, KV-cache manager, autoregressive loop, stream decoder
5. **Additional processor components** (§36) — pre/post stages
   beyond what's already sketched.
   **Tokenizers are NOT in this list** (§37 correction 2026-09-05):
   BPE / WordPiece / SentencePiece / Unigram / byte-BPE all live
   in stringcheese
   (`~/git/stringcheese/crates/stringcheese-tokenizer-hf` +
   `-tokenizer-tiktoken` + `-tokenizer-component-*`). This
   framework consumes stringcheese; it does not reimplement
6. **Static composition** (§43) — component linker producing
   prelinked `.wasm` artifacts that export the semantic WIT
7. **Test-vector-based verification runner** (§26-§28) — conformance
   suite + verification receipts (external to package hash)
8. **Cognition JS package** (§55) — `@tegmentum/cognition` on npm
9. **CMP-metadata lens + composition-graph visualization**
   (§80-§81) — overlay Cognition-specific info (capability
   contracts, artifact digests, resolver choices) on top of the
   composition graph. Short term the graph is `wac`'s output; long
   term it's wasmos `sys-compose::plan-v1` (see §13 amendment
   2026-09-05). Not a bespoke language server
10. **`solve()` semantic mapping** (§65) — future layer atop this
    framework

### What this framework does NOT change

- The TRI identity system (`teg:` scheme stays canonical; §22's
  `cognition://` syntax is an aliased external form)
- The `cognition-runtime::Engine` trait (§18)
- The `cognition_resolver::CapabilityResolver` selection algorithm (§21)
- The `cognition-lockfile` format (§23)
- The 6 shipped capability WITs (transcribe / recognize / embed /
  classify / detect / ocr)
- The 4 shipped engine adapters (ORT / LiteRT / TVM / ExecuTorch)

### Priority-ordered work queue

**Highest (unblocks most of the framework):**

1. ~~Design the CMP archive format + pipeline description
   (§11-§13)~~ — DONE 2026-09-01. Pipeline description landed as
   WIT world + wac composition (see
   `docs/spec/cognition-package-composition.md`) rather than the
   originally-planned `.cog` DSL — the DSL turned out to duplicate
   wac's existing surface. CMP archive format in
   `docs/spec/cognition-model-package-format.md`.
2. ~~Ship `cognitionc` MVP: packaging tool that resolves TRI deps
   via `cognition-resolver`, invokes `wac plug`, computes digests,
   emits `.cognition` archive.~~ — DONE 2026-09-01. Lives at
   `~/git/xet-wasm/crates/cognitionc/`. Subcommands: `pack`,
   `verify`, `inspect`, `xet-put`, `import-hf`, `fetch-hf`,
   `templates`. 78 tests. Ships a `ComponentResolver` trait for
   `teg:` TRI dispatch and an `ArtifactResolver` trait plus a
   `LocalStoreArtifactResolver` bridge to `cognition-store`.
3. ~~Piper vertical slice as the first `.cognition` package
   (§83)~~ — DONE 2026-09-01. `~/git/cognition-models/piper.cognition/`
   packs via `scripts/pack-piper-cmp.sh` into a
   deterministic 18.61 MiB xet-scheme `.cognition` archive. First
   end-to-end proof of the WIT + wac + CMP + Xet shape. Whisper
   (originally the top pick) deferred to a follow-up because the
   Piper stack was already ready to prove the whole loop.

**High (major user-visible value):**

4. ~~HuggingFace importer~~ — DONE 2026-09-01 for the Rust-side
   substrate. `cognitionc import-hf` + `fetch-hf` cover four
   templates (piper, whisper, bert-encoder, llama), auto-detect
   from `config.json.model_type` (9 model_type values), fetch
   from HF Hub with auth + resume-safe skip-existing. End-to-end
   from HF slug to verifiable `.cognition` archive is four
   commands. Follow-up templates (Llama sharded, GGUF, T5, ViT,
   CLIP) are drop-in additions with no framework surface
   changes.
5. ~~Generation framework (§38-§40)~~ — DONE. Rust surface
   (samplers, GBNF grammar, chat templates, tool-call dispatch,
   AgentLoop) ships in `cognition-llm`. Slice 5b (WIT-facing
   wrap) shipped 2026-09-01 as `crates/cognition-text-generation-
   component/` — WIT contract at `wit/deps/tegmentum-ai/
   text-generation.wit` + Rust-side mirror trait +
   MockBackend impl. Slice 5c (cargo-component build wiring
   the real llama.cpp Backend behind the trait) is a tooling
   step on top.
6. ~~`cognition-huggingface` importer as documented format-
   boundary crate~~ — SUPERSEDED by cognitionc's `hf_import`
   module, which owns the boundary. No separate crate needed.

**Medium (framework completeness):**

7. ~~Additional tokenizer components (WordPiece, SentencePiece,
   BPE, byte-BPE — §37)~~ — DONE via two independent surfaces:
   (a) the vendored
   `~/git/cognition/crates/tokenizer-component/reference/
   tokenizer_component.wasm` (3.4 MiB, pinned at
   tegmentum/tokenizers-wasm@4495b6e); (b) the **stringcheese**
   family
   (`~/git/stringcheese/crates/stringcheese-tokenizer-{hf,
   tiktoken, component, component-cl100k, component-whisper}`),
   which is the LONG-TERM home per the §37 correction landed
   2026-09-05. Ongoing tokenizer work goes to stringcheese, not
   cognition — the vendored blob stays as a working reference
   only. The queue item was written before either surface existed;
   both supersede the "one component per family" plan.
8. ~~Test-vector verification runner + registry
   (§26-§28)~~ — SLICES 8a + 8b DONE 2026-09-01.
   Slice 8a: schema (`VerificationSuite`, `VerificationVector`
   in cognition-manifest) + pack-time structural validator +
   `cognitionc verify-vectors` read-back CLI.
   Slice 8b: `crates/cognition-verify/` runner architecture —
   `VerifyRunner::open(archive)` extracts composed wasm +
   suite; `CapabilityRunner` trait; `RunnerRegistry`
   dispatches by capability TRI; `MockCapabilityRunner`
   exercises the shape without real wasm invocation;
   `RunReport` aggregates per-vector Passed/Failed/Skipped/
   Errored outcomes.
   Slice 8c (per-capability runners: SpeechRunner,
   TranscribeRunner, EmbedRunner, TextGenerationRunner —
   dispatched via wasmtime's dynamic component::Val surface,
   no bindgen per capability) DONE 2026-09-05 in
   `crates/cognition-verify/src/capabilities.rs`. Each
   pre-baked constructor emits a `WasmtimeCapabilityRunner`
   with the right InvocationTarget + TOML→Val input
   projection + Val→VectorOutcome output projection for its
   WIT function. A `LinkerCustomizer` seam accepts host-import
   wiring (wasi:*, host:onnx-runtime, host:llama-runtime) from
   downstream callers so the runners stay decoupled from the
   fatter wasi-nn-native-host / wasmos-runtime dep stack.
   Slice 8d (fat runner) DONE 2026-09-05 in
   `crates/cognition-verify-native/`. Sibling crate that pulls
   wasmtime-wasi + cognition-llama-runtime-host; ships
   `NativeTextGenerationRunner` implementing
   `cognition_verify::CapabilityRunner` with wasi:* +
   host:llama-runtime pre-wired in the linker + a preopen for
   `/models/llm/model.gguf`. Reuses the base projectors (now
   public: `project_text_generation_input` /
   `_output` etc.) so schema stays consistent. Slice 8e (ORT
   lanes) DONE 2026-09-05 — same crate adds
   `NativeSpeechRunner`, `NativeTranscribeRunner`,
   `NativeEmbedRunner` with `host:onnx-runtime@0.1.0` +
   host:llama-runtime on ONE shared `ResourceTable` (so a
   composed wasm that stitches a retrieval encoder + an LLM
   generator works too). Configurable preopens (piper voice,
   whisper models, nomic-embed etc.) + envs + argv via a
   `Preopen` builder. Pulls only `wasmos-host-primitives-w48`,
   not the full `wasi-nn-native-host` stack — keeps LiteRT +
   ExecuTorch + TVM + OpenVINO native-toolchain requirements
   out of the base build path. Slice 8f queues a fatter sibling
   crate that registers all five engine lanes for callers with
   the full native toolchain.
9. ~~`@tegmentum/cognition` npm package (§55)~~ —
   SLICE 9a DONE 2026-09-01 at `packages/cognition/`.
   Reads `.cognition` archives via JSZip + smol-toml.
   Exports openCmp / openCmpFromUrl, Cmp handle,
   MemoryArtifactResolver + HuggingFaceXetResolver,
   parseXetPointer helper. SLICE 9b DONE 2026-09-05 — real
   `WasmosBrowserInvoker` (boot + parse + register-routers +
   instantiateWithImports + callExport + decode) with a boot
   cache per composed wasm; `JcoInvoker` for ahead-of-time
   `jco transpile` outputs (namespaced by kebab→camelCase
   interface path); improved `MockInvoker` capturing call
   history. Per-CMP router wiring stays caller-side (see
   `web/src/runtime/speech.js` for the fat wiring worked example).
   50 tests across the JS package.
10. ~~`pipeline("task", model)` Transformers.js facade
    (§33)~~ — SLICE 10a DONE 2026-09-01. `pipeline(task,
    model, options)` shipped in `packages/cognition/src/
    pipeline.mjs`. TASK_TO_CAPABILITY covers 7 task slugs
    across 4 capabilities (asr, tts, embed, text-gen). SLICE
    10b DONE 2026-09-05 — `TASK_ADAPTERS` in
    `packages/cognition/src/adapters.mjs` implements
    prepareInput / shapeOutput for all 7 tasks (asr, tts,
    feature-extraction, sentence-similarity, text-generation,
    text2text-generation, chat). Pipeline now injects
    `interface` (capability TRI minus `@version`) into the
    invoker context so `WasmosBrowserInvoker`/`JcoInvoker`
    reach the right WIT export without additional plumbing.

**Lower (nice-to-have):**

11. ~~Static component composition linker (§43)~~ — DONE via
    `wac plug` semantics inside cognitionc's compose module.
    Composition substrate options (wasmos `sys:compose/emit`
    when a host impl lands, `compose:dynlink` for runtime
    dlopen) documented at
    `docs/spec/cognition-package-composition.md` §Composition
    substrate.
12. ~~`.cog` LSP + VS Code extension (§80)~~ — obsolete after the
    WIT + wac pivot. Replace with a small CMP-metadata lens on top
    of the existing wac tooling if desired
13. ~~VelaFlow / xyFlow graph editor integration (§81)~~ —
    SLICE-1 DONE 2026-09-01 (Rust emit). SLICE-2 DONE
    2026-09-03 (JS viewer). Rust emit ships in
    `cognitionc graph <cmp-src> [--format ast|xyflow]`;
    `--format xyflow` produces `{nodes, edges, schema}` in
    ReactFlow-ready shape (let→component, import→import,
    export→export nodes; NewExpr args → edges) schema-tagged
    `cognitionc-graph/xyflow/1.0`. JS viewer lives at
    `web/src/PipelineGraphPanel.jsx` — auto-loads
    `/wasi-stack.xyflow.json`, upload lets a caller drop any
    xyflow emit locally, dagre auto-layout LR, per-kind
    styling (solid=component, dashed=import, filled=export).
    Wired into the pilot Vela shell via `App.jsx`'s
    `pipeline-graph` tab.
14. ~~`cognition://` alias variant on TRI parser (§22)~~ —
    DONE 2026-09-01. `ResourceId::from_str` accepts both
    `teg:model/<ns>/<name>[@<rev>]` (canonical) and
    `cognition://<ns>/<name>[@<rev>]` (alias, implies
    kind=model). Display always emits canonical `teg:` form.

### Queue status snapshot — 2026-09-01 (end of framework arc)

**Every queue item has a shipped slice.** The framework's
substrate is complete across all three surfaces (Rust
packaging tool, Rust runtime crates, JS consumer package).
Remaining work is per-item follow-on slices that plug into
established seams, not new architecture.

**Highest** — all four DONE:
- #1 CMP format + WIT+wac pivot
- #2 cognitionc packaging tool (10 subcommands)
- #3 First real .cognition (piper, 18.61 MiB Xet-scheme)
- #4 HF importer (4 templates, auto-detect, fetch, auth)

**High** — all three DONE:
- #5 Generation framework (Rust in cognition-llm; WIT-facing
  scaffold in `cognition-text-generation-component`)
- #6 Superseded by cognitionc's hf_import
- (#4 counted above)

**Medium** — all four have shipped slices:
- #7 Tokenizer components — DONE via vendored
  `tokenizer-component/reference/tokenizer_component.wasm`
- #8 Test-vector — slice 8a (schema + validator) + slice 8b
  (runner scaffold in `crates/cognition-verify/`) DONE
- #9 npm package — slice 9a DONE at `packages/cognition/`
- #10 pipeline() facade — slice 10a DONE

**Lower** — all four resolved:
- #11 DONE via wac in cognitionc + wasmos substrate note
- #12 OBSOLETE (WIT+wac pivot)
- #13 Rust source-data emit DONE via `cognitionc graph
  --format xyflow`
- #14 `cognition://` alias DONE in cognition-id

Concrete numbers this arc produced:
- **11 cognitionc CLI subcommands**: pack, verify, inspect,
  xet-put, import-hf, fetch-hf, templates, pipeline,
  verify-vectors, graph, plan.
- **4 shipped architecture templates** covering 9 auto-
  detectable HF model_type values (whisper, bert, distilbert,
  roberta, mpnet, xlm-roberta, minilm, llama, mistral).
- **Piper CMP archive**: 78.89 MiB (path scheme) → 18.61 MiB
  (Xet scheme). Larger models win proportionally more —
  a Llama-70B CMP is a few KB of manifest + tokenizer glue +
  Xet pointers, not 140 GB of weights.
- **End-to-end from any of ~500 k HF repos to a verifiable
  `.cognition` archive in 4 commands**: fetch-hf → import-hf
  → pack → verify (or 1 command via `cognitionc pipeline`).
- **3 new crates shipped this arc**: `cognitionc`,
  `cognition-verify`, `cognition-text-generation-component`.
- **1 new JS package shipped**: `@tegmentum/cognition`.
- **~230 tests** across cognition-manifest, cognition-id,
  cognitionc lib, cognitionc CLI, cognition-verify,
  cognition-text-generation-component, and packages/cognition.

**Per-item next-slice notes** (what turns each shipped
scaffold into a "runs real bytes end-to-end" completion):

- **#5 slice 5c** — DONE 2026-09-05
  (`scripts/build-text-generation-component.sh` +
  `cargo component build --release`). Wasi-p2 component
  exporting `tegmentum:ai/text-generation` builds cleanly with
  the MockBackend + gets staged as
  `dist/text-generation.mock.wasm` (~72 KB) for downstream
  `wac plug` composers.
- **#5 slice 5d** — DONE 2026-09-05. Three-piece ship:
    * `wit/deps/host-llama-runtime/llama-runtime.wit` — new
      Layer-1 primitive package `host:llama-runtime@0.1.0`
      (session.load / session.generate / session.embed +
      sampling-options / event / stop-reason / runtime-error).
      Mirrors `host:onnx-runtime@0.1.0`'s shape verbatim.
    * `crates/cognition-llama-runtime-host/` — native
      wasmtime satisfier. Wraps
      `cognition-ggml-adapter::LlamaCppBackend`; carries
      `LlamaRuntimeSession` resource + `runtime::Host` /
      `runtime::HostSession` impls on `ResourceTable`;
      `add_llama_runtime_to_linker` public helper. 5 unit
      tests (options mapping, event mapping — token/text/no-
      terminal-synthesized, GGUF magic reject).
    * `crates/cognition-text-generation-component-llama/` —
      sibling of `cognition-text-generation-component`.
      Guest wasi-p2 component that imports host:llama-runtime
      + reads the GGUF from wasi:filesystem preopen
      `/models/llm/model.gguf` (overridable via `MODEL_PATH`),
      lazy-loads the session on first `generate`, dispatches
      through the imported host session. Boundary: exports
      `tegmentum:ai/text-generation`, imports
      `host:llama-runtime` + wasi:cli + wasi:filesystem.
      Staged as `dist/text-generation.llama.wasm` (~117 KB).
    Build: the guest wasm builds via
    `scripts/build-text-generation-component-llama.sh`; the
    native host crate requires wsvm removed from PATH (see
    `.cargo/config.toml` note). No slice 5e queued.
- **#8 slice 8c** — DONE 2026-09-05
  (`cognition-verify::capabilities`). SpeechRunner /
  TranscribeRunner / EmbedRunner / TextGenerationRunner ship
  as pre-baked `WasmtimeCapabilityRunner`s that dispatch via
  wasmtime's dynamic `component::Val` surface (no per-
  capability bindgen). LinkerCustomizer seam accepts host
  imports; slice-8d fat runner (wasi-nn-native-host + wasmos
  runtime) plugs into that seam without touching the
  projection layer.
- **#9 slice 9b + #10 slice 10b** — DONE 2026-09-05
  (`packages/cognition/src/{invoker,pipeline,adapters}.mjs`).
  `WasmosBrowserInvoker` boots @tegmentum/wasmos-browser
  (bootComponentGuest short-cut + bootRuntimeGuest fallback),
  caches per-composed-wasm; `JcoInvoker` dispatches through a
  jco-transpiled JS module via namespaced lookups; `MockInvoker`
  captures call history. `TASK_ADAPTERS` implements
  prepareInput/shapeOutput for all 7 task slugs. Pipeline
  injects `interface` (capability TRI minus `@version`) into
  the invoker ctx so both invokers reach the right export.
  Per-CMP router wiring stays caller-side (matches the
  web/src/runtime/*.js pattern).
- **#13 slice 2** — DONE 2026-09-03 at
  `web/src/PipelineGraphPanel.jsx`. See queue item #13.

### Amendment log — 2026-09-05

Two ownership / target-substrate corrections landed today; earlier
sections + status-table rows updated in place, this log tracks the
change.

**§37 Tokenizers — owner is stringcheese, not cognition.**
The framework spec had been written as if cognition would build
tokenizer components directly. Correction: stringcheese
(`~/git/stringcheese/`) already owns BPE / WordPiece /
SentencePiece / Unigram / byte-BPE via `stringcheese-tokenizer-hf`
+ `-tokenizer-tiktoken` + `-tokenizer-component-*`. Cognition
consumes stringcheese components + provides the Cognition-side
capability WIT + package-identity discipline; new tokenizer work
goes to stringcheese, not `cognition/crates/tokenizer-*`. §37
body rewritten to make ownership explicit; "what this framework
adds" list item #5 downgraded ("Additional processor components"
only, no tokenizers); §0 status-table row updated.

**§13 Composition — long-term target is wasmos `sys-compose`,
not `wac`.**
The 2026-09-01 pivot away from the `.cog` DSL correctly pointed
at WIT + composition tooling, but hard-coded `wac`. Correction:
wasmos ships a runtime composition service —
`~/git/wasmos/wit/deps/sys-compose/{plan, emit, exec, blobs,
trust, package}` — that provides everything `wac` does plus:
deterministic `emit-key` + `exec-key` cache identity,
component-id + digest as first-class plan fields, `policy` +
`linkage-mode` + trust boundaries per import binding, runtime
composition (swap by publishing a new plan, wasmos re-composes
on demand). `wac` stays as build-time authoring / non-wasmos
tooling; wasmos-hosted pipelines emit `sys-compose::plan-v1`
records and let wasmos do the compose at load time. §13 gains a
2026-09-05 amendment block; §15 (cognitionc) gets a follow-on
migration note; §0 status-table rows for §13 / §15 / §80–81
updated.

Neither correction requires new architecture — both are
reassignments of ownership / substrate to the right layer. No
shipped code changes; the corrections are entirely spec-side.

### Follow-on shipped 2026-09-05 (same day as amendments)

The two 2026-09-05 amendments each named a concrete follow-on;
both landed the same day:

- **§37 tokenizer capability WIT** — `wit/spec/tokenizer.wit`
  ships the cognition-framework-scoped tokenizer surface
  (encode/decode wire shape identical to
  `tegmentum:tokenizer@0.1.0`; adds identity + special-tokens +
  chat-template + added-tokens accessors). Stringcheese
  components implement both interfaces from the same impl.
  Commit 22c8957.
- **§15 sys-compose migration stage 1** — cognitionc emits
  `sys-compose::plan-v1` records as canonical JSON via
  `cognitionc plan <cmp-src>`. Component digests are empty
  placeholders at stage 1.
  xet-wasm commit b7c42d3.
- **§15 sys-compose migration stage 2** — `PlanBuildOptions`
  threads `CmpManifest` + `ArtifactResolver` through
  `build_plan_v1_with`; walks `manifest.components`, reads
  each entry's bytes (or shortcuts through `teg:@sha256:…`
  and `xet://…/<hex>` pinned refs), fills the plan-v1's
  component-spec digests with real lowercase-hex sha256.
  CLI: `cognitionc plan --resolve-digests
  [--xet-store <dir>]`.
  xet-wasm commit 022518d.
- **§15 sys-compose migration stage 3** — plan-v1 gains
  `to_cbor` / `from_cbor` alongside `to_json`; ciborium
  encodes each record as a CBOR map keyed by the WIT-shaped
  kebab-case names, so the wire bytes mirror the wasmos
  `sys-compose::plan.serialize` output field for field.
  CLI: `cognitionc plan --format cbor [--resolve-digests]
  [--xet-store <dir>]` writes raw CBOR bytes to stdout for
  pipe-through. The wasmos-side `sys-compose::emit-host` handler
  shipped in `wasmos-compose-host` (see §15 row in the crossref
  table); the sys-compose migration is now end-to-end.
  xet-wasm commit b30654d.

Both slices land on top of the 2026-09-01 substrate arc without
touching the existing wac lane — the plan-v1 emit is additive
(a new subcommand alongside `pack`, `verify`, `graph`, …), and
the tokenizer WIT is a new file that doesn't move any existing
consumers off their current package.

---

The rest of this document reproduces the framework spec verbatim
for permanent reference.

---

# 1. Executive Summary

Cognition requires a high-level model framework comparable in usability to Hugging Face Transformers and Transformers.js:

```text
transcribe(model, audio)
classify(model, text)
embed(model, text)
generate(model, prompt)
detect(model, image)
```

The framework must not, however, reproduce the architectural weakness of Transformers-style systems in which model behavior is implicitly reconstructed from:

* model-family-specific library code;
* repository naming conventions;
* configuration files;
* tokenizer metadata;
* processor metadata;
* generation metadata;
* runtime-specific assumptions;
* task-specific pipeline implementations.

In Transformers.js, the user-visible abstraction is simple:

```javascript
pipeline("automatic-speech-recognition", model)
```

but preprocessing, model invocation, generation, token handling, postprocessing, and model-family-specific behavior are largely encoded by the framework. Transformers.js currently exposes separate model, tokenizer, processor, configuration, generation, backend, and pipeline abstractions, while using ONNX Runtime for browser execution.

Cognition SHALL invert this relationship.

> A model package must carry enough executable and declarative information to describe how it is used.

Cognition itself SHALL provide generic machinery for:

```text
resolve
load
validate
compose
type-check
execute
cache
verify
inspect
```

Model-family-specific semantics SHALL reside in the model package or reusable components referenced by that package rather than in a central Cognition collection of special cases.

The resulting architecture is:

```text
Application
    │
    ▼
Semantic Cognition API
    │
    │ transcribe / generate / embed / classify / ...
    ▼
Capability Resolution
    │
    ▼
Compiled Model Package
    │
    ├── preprocessing components
    ├── inference component(s)
    ├── generation/orchestration components
    └── postprocessing components
    │
    ▼
Cognition Runtime Abstraction
    │
    ├── ORT
    ├── TVM
    ├── ExecuTorch
    ├── LiteRT
    └── future engines
```

Hugging Face repositories and Transformers.js-compatible models become an **import format and compatibility surface**, not Cognition's native internal representation.

The guiding design rule is:

> **Compile implicit model conventions into explicit executable components.**

---

# 2. Goals

The framework SHALL provide:

1. Semantic APIs based on user intent rather than tensor mechanics.
2. First-class typed model capabilities.
3. Explicit processing graphs.
4. Reusable preprocessing and postprocessing components.
5. Backend-independent model execution.
6. Deterministic model/package identity.
7. Model package verification.
8. Test-vector-based conformance.
9. Inspection and explainability of the constructed execution graph.
10. Hugging Face model repository import.
11. Transformers.js-compatible convenience APIs where useful.
12. Automatic backend selection.
13. Browser and server operation from the same semantic model package.
14. Compatibility with Cognition's distributed model cache.
15. Zero requirement for JavaScript inside the core architecture.
16. WebAssembly Component Model composition as the standard extension mechanism.

---

# 3. Non-Goals

The framework SHALL NOT:

* duplicate PyTorch;
* provide a general training framework in the first implementation;
* require Hugging Face repository conventions internally;
* use JavaScript classes as its model abstraction;
* hard-code every supported architecture into Cognition;
* infer application semantics solely from tensor names or dimensions;
* make ONNX the canonical model representation;
* expose ORT, TVM, LiteRT, or ExecuTorch details through normal semantic APIs;
* assume that a model consists of one inference graph;
* require every pipeline operation to execute inside the inference engine;
* silently accept incompatible tokenizers/processors;
* assume that repository name equals model identity.

---

# 4. Design Principles

## 4.1 Semantic interfaces precede engine interfaces

Applications should normally invoke:

```text
transcribe()
translate()
generate()
embed()
classify()
detect()
segment()
synthesize()
```

rather than:

```text
create_session()
allocate_tensor()
run_graph()
read_output()
```

The tensor interface remains available as a lower-level escape hatch.

---

## 4.2 Pipelines are composition, not framework magic

A pipeline SHALL NOT primarily be represented by a giant model-specific Cognition class.

A pipeline is a graph of typed components:

```text
audio
  │
  ▼
decode
  │
  ▼
resample
  │
  ▼
feature extraction
  │
  ▼
model
  │
  ▼
decoder
  │
  ▼
text
```

The graph may be declaratively described, statically linked, dynamically composed, or packaged as a precomposed WebAssembly component.

---

## 4.3 The package owns model-specific behavior

Cognition SHOULD know how to execute:

```text
processor component
model component
decoder component
```

Cognition SHOULD NOT need to know:

```text
Whisper requires exactly this JavaScript class.
Llama requires exactly this hard-coded generation function.
CLIP requires this special branch in pipeline.ts.
```

Architecture knowledge belongs in reusable components associated with the package.

---

## 4.4 Everything important is inspectable

Given any semantic invocation:

```text
cognition transcribe whisper-small audio.wav
```

the user MUST be able to ask:

```text
cognition explain whisper-small --capability transcribe
```

and receive a graph similar to:

```text
audio/*
  │
  ├─ decode-audio@1.2.0
  │
  ├─ resample@1.0.3 [16000 Hz mono]
  │
  ├─ whisper-log-mel@2.1.0
  │
  ├─ whisper-small-encoder@sha256:...
  │      engine: ORT
  │
  ├─ whisper-small-decoder@sha256:...
  │      engine: ORT
  │
  ├─ autoregressive-generation@1.3.0
  │
  └─ whisper-token-decoder@2.1.0
  │
  ▼
transcript
```

There must be no invisible "because Transformers knows Whisper" step.

---

# 5. Conceptual Model

Cognition SHALL distinguish five separate concepts.

## 5.1 Model Artifact

An executable learned function.

Examples:

```text
encoder.onnx
decoder.onnx
model.pt2
model.tflite
compiled-tvm-module
```

A raw model artifact may expose only tensors.

---

## 5.2 Processor

Converts semantic domain data into model-compatible inputs.

Examples:

```text
text → token IDs
audio → log-Mel features
image → normalized tensor
FHIR observation → feature vector
```

---

## 5.3 Postprocessor

Converts model outputs into semantic outputs.

Examples:

```text
logits → classifications
token IDs → text
bounding-box tensors → detections
CT segmentation tensor → labeled volume
```

---

## 5.4 Pipeline

A composition of processors, learned model functions, control-flow components, and postprocessors.

A pipeline MAY include multiple model invocations.

---

## 5.5 Capability

A semantic contract exposed by a complete package.

Examples:

```text
cognition:text-generation
cognition:embedding
cognition:automatic-speech-recognition
cognition:image-classification
cognition:object-detection
```

A capability defines what the caller can do.

This is the primary user-facing abstraction.

---

# 6. Architecture

```text
┌────────────────────────────────────────────────────────────┐
│                  Application / Framework                   │
│      JS · Rust · Java · Python · Vela · WASI guest         │
└─────────────────────────────┬──────────────────────────────┘
                              │
                      Semantic Cognition API
                              │
                              ▼
┌────────────────────────────────────────────────────────────┐
│                  Capability Layer                          │
│                                                            │
│ transcribe   generate   embed   classify   detect          │
│ translate    rerank     segment synthesize ...             │
└─────────────────────────────┬──────────────────────────────┘
                              │
                              ▼
┌────────────────────────────────────────────────────────────┐
│              Package / Pipeline Resolver                   │
│                                                            │
│ manifest resolution                                        │
│ dependency resolution                                      │
│ type checking                                              │
│ graph construction                                         │
│ implementation selection                                   │
│ backend negotiation                                        │
└─────────────────────────────┬──────────────────────────────┘
                              │
                              ▼
┌────────────────────────────────────────────────────────────┐
│               Component Execution Graph                    │
│                                                            │
│ processor → learned model → orchestration → postprocessor  │
└─────────────────────────────┬──────────────────────────────┘
                              │
                              ▼
┌────────────────────────────────────────────────────────────┐
│                 Cognition Runtime API                      │
│                                                            │
│ model loading                                              │
│ tensor execution                                           │
│ device selection                                           │
│ memory management                                          │
│ streaming                                                  │
│ telemetry                                                  │
└───────────┬────────────┬─────────────┬────────────┬─────────┘
            │            │             │            │
            ▼            ▼             ▼            ▼
           ORT          TVM       ExecuTorch      LiteRT
```

---

# 7. Semantic Capability Interfaces

Capabilities SHALL be represented as versioned WIT interfaces.

Initial namespace:

```text
tegmentum:cognition
```

Potential package structure:

```text
tegmentum:cognition-types
tegmentum:cognition-model
tegmentum:cognition-runtime
tegmentum:cognition-text
tegmentum:cognition-audio
tegmentum:cognition-image
tegmentum:cognition-generation
tegmentum:cognition-pipeline
tegmentum:cognition-registry
```

---

# 8. Core Types

Example WIT:

```wit
package tegmentum:cognition-types@0.1.0;

interface tensor {
    enum scalar-type {
        bool,
        u8,
        i8,
        u16,
        i16,
        u32,
        i32,
        u64,
        i64,
        f16,
        bf16,
        f32,
        f64,
    }

    record shape {
        dimensions: list<u64>,
    }

    resource tensor {
        dtype: func() -> scalar-type;
        shape: func() -> shape;
    }
}
```

Semantic media types SHOULD be separate from tensors.

For example:

```wit
record audio {
    samples: list<f32>,
    sample-rate: u32,
    channels: u16,
}
```

Later implementations SHOULD support zero-copy/resource-based media buffers.

---

# 9. Semantic Capability Example: Transcription

```wit
package tegmentum:cognition-audio@0.1.0;

interface transcription {
    use tegmentum:cognition-types/audio.{audio};

    record transcribe-options {
        language: option<string>,
        timestamps: bool,
        translate: bool,
    }

    record segment {
        start-ms: u64,
        end-ms: u64,
        text: string,
    }

    record transcript {
        text: string,
        language: option<string>,
        segments: list<segment>,
    }

    transcribe: func(
        input: audio,
        options: transcribe-options
    ) -> result<transcript, string>;
}
```

The application knows nothing about:

* Whisper;
* ONNX;
* Mel spectrograms;
* token IDs;
* autoregressive decoding.

---

# 10. Semantic Capability Example: Text Generation

```wit
package tegmentum:cognition-text@0.1.0;

interface generation {
    record generation-options {
        max-new-tokens: option<u32>,
        temperature: option<f32>,
        top-p: option<f32>,
        top-k: option<u32>,
        seed: option<u64>,
        stop: list<string>,
    }

    record generated-text {
        text: string,
        finish-reason: string,
    }

    generate: func(
        prompt: string,
        options: generation-options
    ) -> result<generated-text, string>;
}
```

Streaming SHOULD be provided through a separate stream-oriented interface.

---

# 11. Model Package

The fundamental Cognition distribution object is not simply an ONNX file.

It is a **Cognition Model Package**, abbreviated CMP.

A CMP represents:

```text
capability
+
pipeline
+
artifacts
+
dependencies
+
configuration
+
identity
+
verification
```

Example:

```text
whisper-small.cognition/
    cognition.toml
    pipeline.cog
    components/
    models/
    tests/
    metadata/
```

A single-file archive MAY be used for transport.

Content-addressed storage SHALL allow files to remain individually addressable.

---

# 12. Package Manifest

Example:

```toml
[package]
format = "cognition-model-package"
format-version = "1"
name = "whisper-small"
namespace = "openai"
version = "1"
digest = "sha256:..."

[model]
family = "whisper"
variant = "small"

[[capability]]
interface = "tegmentum:cognition-audio/transcription@0.1.0"
implementation = "pipeline:transcribe"

[[capability]]
interface = "tegmentum:cognition-audio/translation@0.1.0"
implementation = "pipeline:translate"

[dependencies]
audio-decode = "tegmentum:cognition-audio-decode@^1"
whisper-processor = "tegmentum:whisper-processor@2"
generation = "tegmentum:cognition-autoregressive@^1"
whisper-tokenizer = "tegmentum:whisper-tokenizer@2"

[[artifact]]
name = "encoder"
digest = "sha256:..."
media-type = "application/vnd.onnx"
path = "models/encoder.onnx"

[[artifact]]
name = "decoder"
digest = "sha256:..."
media-type = "application/vnd.onnx"
path = "models/decoder.onnx"
```

---

# 13. Pipeline Description

> **DESIGN PIVOT — 2026-09-01.** This section originally proposed a
> bespoke `.cog` pipeline DSL (parser + type checker + IR emitter).
> Reassessment showed every construct duplicated existing surface in
> WebAssembly Composition (`wac`) + WIT. The pivot lands as
> `docs/spec/cognition-package-composition.md` — pipelines are
> **WIT worlds + `.wac` compositions**, using the same tools the
> shipped composed lanes (piper, inflect, detect, embed) already
> use. The rest of this section below is retained for context but
> represents pre-pivot thinking; treat the wac-based spec as
> authoritative.
>
> **AMENDMENT — 2026-09-05.** `wac` is the transitional composition
> tool. **The long-term composition service is wasmos's
> `sys-compose`** (`~/git/wasmos/wit/deps/sys-compose/{plan.wit,
> emit.wit, exec.wit, blobs.wit, trust.wit, package.wit}`) — a WIT
> interface a wasm component (or the host) invokes at runtime to
> compose components against a declarative `plan-v1` record. What
> `sys-compose` provides that `wac` doesn't:
>
> - `emit-key` + `exec-key` — deterministic composition + execution
>   cache identity, wasmos-owned. No caller-side reproducibility
>   discipline needed.
> - `component-id` + content-`digest` as first-class fields in
>   `plan-v1` (not command-line file paths).
> - `policy` + `linkage-mode` + trust-boundary primitives on every
>   import binding.
> - Runtime composition: swap a component by publishing a new plan
>   with the same emit-key envelope; wasmos re-composes on demand
>   and caches by digest. `wac` requires re-invocation per build.
>
> The migration lane: cognitionc keeps invoking `wac plug` today
> for compositions outside the wasmos abstraction path; every new
> pipeline written against the wasmos runtime SHOULD emit a
> `sys-compose::plan-v1` record and let wasmos handle the compose
> at load time. The `.wac` file form stays valid — it's the
> human-readable authoring surface; the composed artifact is
> reproducible via either wac or sys-compose against the same
> plan.

Cognition SHALL define an explicit pipeline graph format.

Working name:

```text
Cognition Graph
.cog
```

The format SHOULD eventually have both:

* human-readable source representation;
* canonical binary representation.

The initial implementation MAY use TOML or JSON for expediency, but the internal graph model SHALL not depend on either.

Example conceptual syntax:

```text
pipeline transcribe(audio: audio) -> transcript {

    decoded =
        audio.decode(audio)

    resampled =
        audio.resample(decoded,
            rate = 16000,
            channels = 1)

    features =
        whisper.features(resampled)

    encoded =
        model.encoder(features)

    tokens =
        autoregressive.generate(
            model = model.decoder,
            context = encoded,
            config = generation
        )

    result =
        whisper.decode(tokens)

    return result
}
```

This source is compiled into a typed execution graph.

---

# 14. Graph IR

The compiler SHALL lower pipelines into Cognition Graph IR.

Example:

```text
Graph {
    Inputs:
      %0 audio

    Nodes:
      %1 = Call decode-audio(%0)
      %2 = Call resample(%1, 16000, 1)
      %3 = Call whisper-features(%2)
      %4 = Infer encoder(%3)
      %5 = Call autoregressive-decoder(%4, decoder)
      %6 = Call whisper-token-decode(%5)

    Output:
      %6 transcript
}
```

Every edge MUST have a type.

Every component import/export MUST be type checked.

---

# 15. Pipeline Compiler

> **DESIGN PIVOT — 2026-09-01.** After the §13 pivot to WIT + wac,
> `cognitionc` is no longer a compiler in the parser+typechecker+
> codegen sense. Its remaining scope is packaging:
>
> 1. Read `cognition.toml`;
> 2. Resolve TRI-shaped deps via `cognition-resolver`;
> 3. Invoke `wac plug` (via the `wac-graph` Rust library) against
>    `pipeline.wac`;
> 4. Verify artifact digests, compute the composed component's
>    digest;
> 5. Emit a deterministic-ZIP `.cognition` archive per
>    `docs/spec/cognition-model-package-format.md`.
>
> Steps below (parse pipeline source → produce Graph IR →
> optimization → component composition) are subsumed by wac's own
> pipeline. Retained here as background.
>
> **AMENDMENT — 2026-09-05.** Follow-on migration: step 3 should
> emit a `sys-compose::plan-v1` record (component-specs + import
> bindings + policy + linkage-mode) and let wasmos's
> `sys-compose::emit` do the composition at load time. The
> resulting `emit-key` becomes step 4's composed-artifact digest
> for free — one less discipline cognitionc has to enforce.
> Wac stays wired for build-time producers that don't want the
> wasmos runtime dependency (external CI, non-wasmos hosts). See
> §13 amendment 2026-09-05 for the rationale.

Introduce:

```text
cognitionc
```

Responsibilities:

```text
parse pipeline source
        ↓
resolve component references
        ↓
resolve model artifacts
        ↓
type check
        ↓
validate capability contract
        ↓
select eligible implementations
        ↓
produce Graph IR
        ↓
optional optimization
        ↓
component composition
        ↓
package signing/hashing
```

Output MAY be:

1. Graph IR interpreted by Cognition;
2. prelinked WebAssembly component;
3. optimized execution plan;
4. all three.

---

# 16. Componentization

Processors and postprocessors SHOULD normally be WebAssembly components.

Examples:

```text
cognition-tokenizer-wordpiece.wasm
cognition-tokenizer-bpe.wasm
cognition-whisper-features.wasm
cognition-image-resize.wasm
cognition-softmax.wasm
cognition-nms.wasm
cognition-generation.wasm
```

This provides:

* sandboxing;
* deterministic interfaces;
* cross-language implementation;
* reuse;
* independent versioning;
* content addressing;
* inspectability.

---

# 17. Learned Model Components

A learned model may be exposed as a component implementing a generic inference interface.

Conceptually:

```wit
interface learned-function {
    infer: func(inputs: list<tensor>) ->
        result<list<tensor>, inference-error>;
}
```

However, packages SHOULD be able to wrap this with stronger interfaces.

For example:

```text
WhisperEncoder:
    mel-features → encoded-features
```

This permits stronger compile-time graph validation.

---

# 18. Runtime Adapter

Cognition's runtime abstraction SHALL be the only layer aware of inference engines.

Example conceptual API:

```rust
trait Runtime {
    fn supports(&self, artifact: &Artifact) -> bool;

    async fn compile(
        &self,
        artifact: &Artifact,
        target: &ExecutionTarget,
    ) -> Result<CompiledModel>;

    async fn run(
        &self,
        model: &CompiledModel,
        inputs: &[Tensor],
    ) -> Result<Vec<Tensor>>;
}
```

Implementations:

```text
OrtRuntime
TvmRuntime
ExecuTorchRuntime
LiteRtRuntime
```

WasmOS SHALL be the preferred host/runtime substrate.

---

# 19. Backend Selection

The pipeline SHALL NOT normally specify:

```text
use ORT
```

Instead it specifies executable alternatives.

Example:

```toml
[[implementation.encoder]]
artifact = "encoder.onnx"

[[implementation.encoder]]
artifact = "encoder.tvm"

[[implementation.encoder]]
artifact = "encoder.pte"
```

The resolver selects based on:

```text
compatibility
device support
benchmark data
local availability
cache state
memory
user policy
power constraints
determinism constraints
```

Example:

```text
Whisper encoder

available:
    ONNX        ✓
    TVM         ✓
    ExecuTorch  ✗

environment:
    browser
    WebGPU available

policy:
    minimize latency

selected:
    TVM/WebGPU
```

---

# 20. Execution Planning

Pipeline compilation and model execution MUST be separate phases.

```text
Pipeline
   ↓
Logical Graph
   ↓
Resolved Graph
   ↓
Execution Plan
   ↓
Runtime
```

A resolved graph determines *what components will execute*.

An execution plan determines *where and how they execute*.

This distinction permits:

```text
processor on CPU
encoder on WebGPU
decoder on CPU
postprocessor on CPU
```

without altering semantic package identity.

---

# 21. Capability Resolution

Given:

```text
load(model)
model.transcribe(audio)
```

Cognition performs:

```text
resolve package
      ↓
find capability implementation
      ↓
validate capability version
      ↓
resolve dependencies
      ↓
construct typed graph
      ↓
choose engine implementations
      ↓
execute
```

A package MUST fail at load/compile time when required components cannot be resolved.

It SHALL NOT defer obvious structural incompatibilities until arbitrary runtime code fails.

---

# 22. Model Identity

Cognition SHALL use content-based identities.

Suggested external syntax:

```text
cognition://openai/whisper-small@sha256:abcdef...
```

The digest SHOULD commit to the canonical package manifest and dependency lockfile.

It MUST ultimately identify the complete semantic package, not merely the neural weights.

Therefore changing any behaviorally significant element creates a distinct package identity:

```text
weights
tokenizer
processor
generation defaults
pipeline
postprocessor
dependencies
```

This solves the ambiguity where two systems claim to run "the same model" while actually executing materially different pipelines.

---

# 23. Package Lockfile

Packages SHALL support a resolved lockfile.

Example:

```text
cognition.lock
```

Containing:

```text
component name
version
digest
origin
signature
dependency closure
```

This enables exact reproducibility.

---

# 24. Canonicalization

The manifest and pipeline graph SHALL have canonical representations suitable for hashing and signing.

Two semantically identical packages SHOULD produce stable identities when their canonical dependency set is identical.

Avoid hashing superficial formatting differences.

Recommended canonical representation:

```text
canonical CBOR
```

or another deterministic binary encoding.

JSON SHALL NOT be the canonical signed representation.

---

# 25. Verification

Cognition SHALL distinguish:

```text
available
loadable
compatible
verified
certified
```

A package being syntactically loadable is not equivalent to being known-good.

---

# 26. Test Vectors

Every published capability SHOULD carry conformance vectors.

Example:

```text
tests/
    transcription-001.input
    transcription-001.expected
    transcription-002.input
    transcription-002.expected
```

A vector records:

```text
semantic input
options
expected semantic output
comparison method
tolerance
```

Comparison mechanisms include:

```text
exact
numeric tolerance
token equality
classification threshold
structural equality
WER threshold
embedding cosine tolerance
image metric
```

---

# 27. Verification Record

Verification SHOULD be external to immutable package content.

Example:

```text
Package:
    cognition://openai/whisper-small@sha256:abc

Capability:
    transcription@0.1

Runtime:
    cognition-ort@1.4

Target:
    wasm32-wasip2

Environment:
    browser/chrome

Tests:
    128/128 pass

Status:
    VERIFIED
```

This permits verification to accumulate without changing the package hash.

---

# 28. Tested Model Registry

The Cognition registry SHOULD distinguish models that merely exist from models that Tegmentum has executed successfully.

Example:

```text
Whisper Small

Capabilities
    ✓ transcription
    ✓ speech translation

Verified engines
    ✓ ORT/Wasm
    ✓ ORT/WebGPU
    ✓ TVM/Wasm
    ? ExecuTorch

Conformance
    cognition-asr/1.0: PASS

Artifact
    sha256:...
```

This SHALL integrate with the planned Cognition distributed model cache.

---

# 29. Hugging Face Importer

Introduce:

```text
cognition import huggingface <repository>
```

Example:

```text
cognition import huggingface openai/whisper-small
```

The importer is intentionally allowed to contain knowledge of Hugging Face conventions.

That complexity belongs at the ecosystem boundary.

---

# 30. Import Phases

```text
Hugging Face repository
        │
        ▼
repository inspection
        │
        ├── config.json
        ├── tokenizer.json
        ├── tokenizer_config.json
        ├── processor configs
        ├── generation config
        ├── ONNX artifacts
        └── safetensors metadata
        │
        ▼
architecture recognition
        │
        ▼
component selection
        │
        ▼
explicit Cognition graph
        │
        ▼
validation
        │
        ▼
conformance execution
        │
        ▼
Cognition Model Package
```

Transformers.js itself follows the general pattern of exporting model architectures to ONNX, wiring support into the library, and adding tests.

Cognition instead converts that implicit wiring into a package graph.

---

# 31. Importer Architecture Adapters

An importer plugin MAY exist for each known family:

```text
hf-whisper-import
hf-bert-import
hf-llama-import
hf-clip-import
hf-vit-import
```

These are import-time translators.

They SHALL NOT become runtime dependencies unless their logic is intentionally packaged as a reusable runtime component.

For example:

```text
hf-whisper-import
```

might detect:

```text
model_type = whisper
processor = WhisperProcessor
tokenizer = WhisperTokenizer
```

and generate:

```text
decode
→ resample
→ whisper-feature-component
→ encoder
→ generation
→ decoder
```

After import, Hugging Face is irrelevant to execution.

---

# 32. Unsupported Import Behavior

The importer SHALL fail transparently.

Example:

```text
$ cognition import huggingface example/new-model

Repository recognized.

Architecture:
    FooTransformerV9

Model artifact:
    model.onnx

Tokenizer:
    recognized

Processor:
    unsupported: FooImageProcessor

Cannot construct capability:
    image-to-text

Missing Cognition component:
    foo-image-processor

Suggested action:
    implement or supply a component implementing:
    cognition:image/processor@1
```

It SHALL NOT guess silently.

---

# 33. Transformers.js Compatibility API

A JavaScript compatibility facade SHOULD be implemented.

Example:

```javascript
import { pipeline } from "@tegmentum/cognition";

const pipe = await pipeline(
    "automatic-speech-recognition",
    "openai/whisper-small"
);

const result = await pipe(audio);
```

This API is syntactic convenience.

Internally:

```text
pipeline(task, model)
       │
       ▼
resolve model capability
       │
       ▼
capability invocation
```

No JavaScript model-family machinery is required.

---

# 34. Preferred Cognition JavaScript API

The native API SHOULD also expose model-first semantics.

```javascript
const model =
    await cognition.model("openai/whisper-small");

const result =
    await model.transcribe(audio);
```

or:

```javascript
const transcriber =
    await cognition.transcriber("openai/whisper-small");

const result =
    await transcriber.transcribe(audio);
```

This is preferable to encoding semantic capability solely as a task string.

---

# 35. Generic Task Aliases

For compatibility, support familiar task names:

```text
automatic-speech-recognition
text-generation
text-classification
token-classification
feature-extraction
image-classification
object-detection
image-segmentation
text-to-speech
translation
```

Transformers.js currently exposes this kind of explicit pipeline task registry.

Cognition SHALL internally map aliases onto versioned interfaces.

Example:

```text
"automatic-speech-recognition"

→

tegmentum:cognition-audio/transcription@0.1
```

Thus task strings remain convenience syntax, not the fundamental type system.

---

# 36. Processor Framework

Cognition SHALL provide standardized processor component interfaces.

Categories:

```text
text tokenizer
text formatter
audio decoder
audio resampler
audio feature extractor
image decoder
image resize/crop
image normalizer
tensor transform
output decoder
```

Processors MAY be chained.

---

# 37. Tokenizers

**Owner:** stringcheese (`~/git/stringcheese/`). This
framework does NOT ship tokenizer implementations; it consumes
stringcheese components. Correction landed 2026-09-05 —
earlier revisions of this section implied cognition would
build tokenizers directly.

## 37.1 Ship state (stringcheese)

The five algorithms this section originally called out are
already implemented in stringcheese, mostly via the HuggingFace
`tokenizers` interop layer:

| Algorithm | Where it lives |
|---|---|
| BPE | `stringcheese-tokenizer-hf` (HF `tokenizers` core dispatch) |
| WordPiece | `stringcheese-tokenizer-hf` |
| SentencePiece | `stringcheese-tokenizer-hf` |
| Unigram | `stringcheese-tokenizer-hf` |
| byte-level BPE | `stringcheese-tokenizer-hf` + `stringcheese-tokenizer-tiktoken` (tiktoken's cl100k variant) |

Componentized instances ship as separate crates:

- `stringcheese-tokenizer-component` — WIT-component wrapper
  around the core `Tokenizer` trait.
- `stringcheese-tokenizer-component-cl100k` — ChatGPT's BPE
  (cl100k_base) as a self-contained component.
- `stringcheese-tokenizer-component-whisper` — Whisper's
  tokenizer as a self-contained component.

## 37.2 What cognition contributes

- A blessed capability WIT (`wit/spec/tokenizer.wit` —
  SHIPPED 2026-09-05) that stringcheese components export in
  addition to their own `tegmentum:tokenizer@0.1.0`. Same
  discipline as the six shipped capability WITs; adds
  cognition-framework-scoped surface on top of the stringcheese-
  compatible encode / decode wire shape:
    * `get-capabilities` — backend identity + vocab shape.
    * `get-special-tokens` — canonical BOS / EOS / UNK / PAD /
      SEP / MASK / CLS ids.
    * `get-added-tokens` — chat-role / tool-call / custom-stop
      tokens registered after training.
    * `get-chat-template` — Jinja template source + role vocab
      the LLM-runtime §16 chat semantics consumes.
    * `get-identity` — package-level identity (model TRI, source
      digest, provider id) so a caller can verify tokenizer +
      model coherence before trusting cross-boundary round-trips.
- Tokenizer-identity manifest fields (vocabulary hash, algorithm,
  version) participate in package identity — same shape §12
  already carries.

## 37.3 Metadata surface (stringcheese-owned)

A tokenizer component SHOULD expose:

```text
vocabulary hash
special tokens
normalization
pre-tokenization
algorithm
version
```

`stringcheese-tokenizer-component`'s WIT exposes these; new
component crates in stringcheese follow that shape by
convention. Tokenizer identity MUST participate in Cognition
package identity — cognitionc computes vocabulary-hash +
algorithm + version into the package digest so a swap of
tokenizer bytes invalidates the package.

## 37.4 What NOT to build here

- New tokenizer crates under `cognition/crates/tokenizer-*`.
  Contribute to stringcheese instead.
- A cognition-specific tokenizer trait. Reuse
  `stringcheese_tokenizer::Tokenizer`.
- A ported JavaScript tokenizer implementation. Even where
  Transformers.js compatibility (§33) needs a JS surface, the
  JS layer wraps a stringcheese-backed component, it does not
  re-implement.

---

# 38. Generation Framework

Generation MUST be separated from model execution.

A decoder-only LLM is not itself the complete text-generation operation.

Generation consists of:

```text
tokenize
      ↓
prefill
      ↓
logits
      ↓
logits processors
      ↓
sampler
      ↓
token
      ↓
KV cache update
      ↓
repeat
      ↓
decode
```

Cognition SHALL provide reusable generation components.

---

# 39. Generation Components

Initial components:

```text
greedy sampler
temperature sampler
top-k sampler
top-p sampler
repetition penalty
minimum length
stop-token processing
beam search
KV-cache manager
stream decoder
```

Model packages specify which components are valid.

---

# 40. Model-Specific Generation

Model-specific generation quirks SHALL be expressed through:

* package configuration;
* reusable components;
* typed adapters.

They SHALL NOT require modifications to a central `generation.rs` containing architecture-specific conditionals unless the behavior is truly generic.

---

# 41. Multimodel Pipelines

A pipeline MAY invoke multiple learned models.

Example:

```text
image
  ↓
object detector
  ↓
crop
  ↓
OCR
  ↓
text classifier
```

The same graph machinery supports MediaPipe-like applications.

This is intentional.

The semantic model framework and Cognition's MediaPipe-like component pipeline SHOULD share the same underlying graph and type system.

---

# 42. Pipeline Reuse

Subgraphs MAY be named and reused.

Example:

```text
component image-standardize:
    decode
    → color-convert
    → resize
    → normalize
```

Packages can reference:

```text
tegmentum:image-standardize@1
```

rather than embedding duplicated implementations.

---

# 43. Static Composition

Where all graph dependencies are known, Cognition SHOULD support component composition into a single component.

```text
pipeline graph
      ↓
component linker
      ↓
transcriber.wasm
```

The resulting artifact directly exports:

```wit
transcribe(...)
```

This provides the strongest realization of the design:

> the pipeline becomes the component.

---

# 44. Dynamic Composition

Dynamic loading MUST remain supported for:

* large models;
* shared processors;
* optional backends;
* distributed model artifacts;
* runtime backend selection.

Therefore Cognition MUST support both:

```text
precomposed package
```

and:

```text
runtime-resolved graph
```

---

# 45. Pipeline Optimization

Graph compilation SHOULD eventually support:

```text
constant folding
dead-node removal
processor fusion
tensor-layout propagation
copy elimination
device-placement optimization
artifact prefetching
shared model elimination
parallel execution
```

Example:

```text
decode → resize → normalize
```

might be fused into one image processor when an implementation exists.

---

# 46. Zero-Copy Dataflow

The graph runtime SHOULD avoid serializing intermediate tensors.

Use resource handles:

```text
tensor-resource
image-resource
audio-resource
buffer-resource
```

Components SHOULD pass handles where host capabilities permit.

This is particularly important for:

* medical images;
* video;
* large embeddings;
* multi-stage vision pipelines.

---

# 47. Streaming

Streaming SHALL be first-class.

Examples:

```text
audio stream → incremental transcript
prompt → generated token stream
video → detection stream
```

Do not model streaming merely as repeated arrays of bytes.

Use WASI/component stream semantics where appropriate.

---

# 48. Error Model

Errors SHALL be structured.

Categories:

```text
package-not-found
unsupported-capability
component-resolution-error
type-error
invalid-input
artifact-error
backend-unavailable
model-load-error
inference-error
processor-error
postprocessor-error
verification-error
resource-exhausted
```

Errors SHOULD identify the graph node that failed.

Example:

```text
processor-error

pipeline:
    transcribe

node:
    whisper-features

cause:
    expected 16000 Hz mono audio

received:
    44100 Hz stereo

resolution:
    resample component was disabled by package policy
```

---

# 49. Inspection API

Expose package introspection programmatically.

```rust
model.capabilities()
model.pipeline(capability)
model.dependencies()
model.artifacts()
model.verification()
model.supported_backends()
```

CLI:

```text
cognition inspect MODEL
cognition graph MODEL
cognition explain MODEL --capability transcribe
cognition verify MODEL
cognition benchmark MODEL
```

---

# 50. Provenance

Imported models SHALL preserve provenance:

```text
origin registry
origin repository
origin revision
original file hashes
license
importer version
conversion tools
conversion options
```

Example:

```toml
[provenance]
source = "huggingface"
repository = "openai/whisper-small"
revision = "abc..."
importer = "cognition-hf-import/0.4"
```

---

# 51. Security

Model artifacts and processor components SHALL be treated as untrusted.

WebAssembly components provide the default sandbox boundary.

Raw model engines MUST NOT permit arbitrary native-code execution through model packages.

This is especially important when importing ONNX or other extensible formats.

Any custom operation SHALL resolve to an explicitly authorized Cognition component rather than loading arbitrary host libraries.

---

# 52. Capabilities and Permissions

Component requirements SHALL be declared.

Example:

```text
filesystem: none
network: none
clock: optional
random: required
gpu: optional
```

A typical model package should require almost no ambient authority.

---

# 53. Cache Integration

The package resolver SHALL integrate with Cognition's content-addressed model cache.

Because every significant artifact has a digest:

```text
processor
model weights
tokenizer
component
pipeline
```

the cache can independently retain and distribute them.

Common components therefore deduplicate naturally across models.

---

# 54. Distributed Model Storage

Package manifests reference hashes rather than requiring monolithic archives.

Example:

```text
Whisper A ───┐
             ├── same tokenizer hash
Whisper B ───┘
```

Only one tokenizer artifact is retained.

This integrates naturally with the planned Xet/sharded Cognition model distribution architecture.

---

# 55. Browser API

Initial browser-facing API:

```javascript
import { cognition } from "@tegmentum/cognition";

const model =
    await cognition.load("openai/whisper-small");

console.log(model.capabilities);

const result =
    await model.transcribe(audio);
```

Optional convenience:

```javascript
const transcribe =
    await cognition.pipeline(
        "automatic-speech-recognition",
        "openai/whisper-small"
    );
```

---

# 56. Rust API

```rust
let model = cognition
    .load("openai/whisper-small")
    .await?;

let transcript = model
    .capability::<Transcription>()?
    .transcribe(audio, options)
    .await?;
```

Capability typing SHOULD avoid stringly typed APIs in Rust.

---

# 57. WIT Guest API

A guest component MAY import capabilities directly.

```wit
import tegmentum:cognition-audio/transcription;
```

This enables one WebAssembly component to invoke another semantic model without knowledge of its backend.

---

# 58. Dependency Injection

Capability implementations SHOULD support dependency substitution.

For example a Whisper package might import:

```text
cognition:runtime/inference
```

rather than instantiate ORT directly.

WasmOS supplies the selected runtime implementation.

This reinforces:

```text
WasmOS = runtime abstraction
Cognition = semantic model abstraction
ORT/TVM/etc = engine implementations
```

---

# 59. Transformers.js Interoperability

There are three desired compatibility levels.

## Level 1 — Model import

Consume models prepared for Transformers.js/Hugging Face.

Highest priority.

## Level 2 — API compatibility

Support equivalent high-level task invocation.

```javascript
pipeline("text-generation", ...)
```

Medium priority.

## Level 3 — Drop-in provider/backend compatibility

Where practical, allow existing Transformers.js applications to delegate inference to Cognition.

Lower priority and dependent on upstream extensibility.

This MUST NOT compromise Cognition's internal architecture.

---

# 60. Why Cognition Is Different

Transformers.js effectively answers:

```text
Given a known model family and Hugging Face metadata,
what JavaScript machinery should I instantiate?
```

Cognition answers:

```text
Given an artifact declaring a semantic capability,
what typed executable graph implements that capability,
and where should each node execute?
```

That difference is foundational.

---

# 61. Example: Whisper Import

Input:

```text
openai/whisper-small
```

Importer finds:

```text
config.json
tokenizer files
processor config
generation config
ONNX artifacts
```

The Hugging Face processor layer exists specifically to prepare inputs such as audio, images, or text for a model; for Whisper it generates the input feature tensor from audio.

Importer recognizes:

```text
architecture: Whisper
capability: ASR
```

It generates:

```text
audio
 ↓
audio-decode
 ↓
resample-16khz
 ↓
whisper-log-mel
 ↓
encoder
 ↓
whisper-autoregressive-generation
 ↓
whisper-token-decoder
 ↓
transcript
```

The graph is type checked.

Known test vectors execute.

If successful:

```text
status = verified
```

The package is then executable without Transformers.js.

---

# 62. Example: BERT Classification

```text
text
 ↓
WordPiece tokenizer
 ↓
input_ids
attention_mask
token_type_ids
 ↓
BERT classifier
 ↓
logits
 ↓
softmax
 ↓
label mapping
 ↓
classification
```

The label mapping belongs to the package.

No `BertForSequenceClassification` Cognition class is necessary.

---

# 63. Example: CLIP

```text
                     ┌─ tokenizer ─ text encoder ─┐
text ──────────────────────────────────────────────┤
                                                  ├─ similarity
image ─ image processor ─ image encoder ──────────┤
                                                  ↓
                                             ranked labels
```

The graph can represent branching and joins.

---

# 64. Example: LLM Generation

```text
prompt
 ↓
chat template
 ↓
tokenizer
 ↓
prefill
 ↓
KV cache
 ↓
decoder loop
 ↓
logits processor
 ↓
sampler
 ↓
stop evaluation
 ↓
token decoder
 ↓
generated text stream
```

Every box is explicit.

That makes generation behavior inspectable and independently replaceable.

---

# 65. Relationship to `solve()`

Cognition's broader model abstraction MAY eventually expose semantic inference through the previously discussed `solve` model.

This design does not require that abstraction for initial implementation.

A future mapping could be:

```text
generate(prompt)       → solve(output)
classify(input)        → solve(class)
transcribe(audio)      → solve(transcript)
```

The semantic capability APIs remain useful ergonomic surfaces regardless.

---

# 66. Relationship to MediaPipe-Like Cognition Graphs

This framework SHOULD share its graph infrastructure with the planned Cognition MediaPipe-like framework.

There should not be:

```text
ModelPipelineGraph
```

and separately:

```text
MediaPipelineGraph
```

unless genuinely necessary.

Both are typed component graphs.

The difference is semantic packaging and convenience APIs.

That means Cognition can eventually express:

```text
camera
 ↓
face detector
 ↓
landmark model
 ↓
pose transform
 ↓
renderer
```

using the same system that expresses:

```text
audio
 ↓
Whisper
 ↓
transcript
```

---

# 67. Proposed Crate Layout

```text
cognition-core
cognition-types
cognition-capability
cognition-package
cognition-manifest
cognition-graph
cognition-graph-ir
cognition-compiler
cognition-resolver
cognition-runtime
cognition-runtime-ort
cognition-runtime-tvm
cognition-runtime-executorch
cognition-runtime-litert
cognition-registry
cognition-cache
cognition-verification
cognition-huggingface
cognition-js
cognition-cli
```

Reusable semantic components SHOULD generally live in their own repositories/packages rather than bloating `cognition-core`.

---

# 68. Internal Rust Traits

Conceptually:

```rust
trait Capability {
    const INTERFACE: InterfaceId;
}

trait ModelPackage {
    fn id(&self) -> PackageId;
    fn capabilities(&self) -> &[CapabilityDescriptor];
    fn graph(&self, capability: &InterfaceId)
        -> Result<Graph>;
}

trait Processor {
    fn input_type(&self) -> Type;
    fn output_type(&self) -> Type;
}

trait Runtime {
    async fn load(
        &self,
        artifact: Artifact
    ) -> Result<ModelHandle>;

    async fn infer(
        &self,
        model: &ModelHandle,
        inputs: &[Tensor]
    ) -> Result<Vec<Tensor>>;
}
```

Do not make the Rust traits the public compatibility contract.

WIT remains the language-neutral contract.

---

# 69. Resolution Algorithm

For:

```text
cognition.load(package)
```

perform:

```text
1. resolve package identity

2. fetch canonical manifest

3. verify manifest digest

4. resolve capability interfaces

5. resolve dependency closure

6. verify dependency hashes

7. load graph IR or compile pipeline source

8. type-check graph

9. enumerate model artifact implementations

10. query WasmOS runtime capabilities

11. choose execution implementations

12. construct execution plan

13. fetch required artifacts

14. compile/preload engines as appropriate

15. return semantic model handle
```

---

# 70. Lazy Loading

Large artifacts SHOULD be loaded lazily where possible.

Calling:

```text
model.capabilities()
```

must not require downloading 4 GB of weights.

Calling:

```text
model.transcribe()
```

only downloads artifacts required for transcription.

---

# 71. Progress Reporting

Loading SHALL expose progress events:

```text
resolving
downloading
verifying
compiling
loading
warming
ready
```

Progress SHOULD identify artifact sizes and cache hits.

This is particularly important in browsers.

---

# 72. Determinism

Execution plans SHOULD optionally support deterministic mode.

Policy:

```text
require deterministic sampler
require fixed seed
disallow nondeterministic kernel
pin artifact hashes
pin component hashes
```

Useful for:

* testing;
* regulated applications;
* clinical applications;
* reproducibility.

---

# 73. Telemetry

Cognition SHOULD collect optional per-node execution metrics:

```text
load latency
compile latency
execution latency
memory
device
cache hit
bytes transferred
```

Example:

```text
Whisper transcription

decode             2.1 ms
resample           1.4 ms
feature extraction 8.2 ms
encoder            48 ms
decoder            129 ms
token decode       0.8 ms
```

This also lets Cognition optimize backend selection empirically.

---

# 74. Model Benchmarks

Registry verification SHOULD maintain benchmark results keyed by:

```text
package hash
runtime hash
hardware class
execution target
```

Backend selection can later use actual observations rather than static preference ordering.

---

# 75. Versioning

Version separately:

```text
capability interfaces
package format
pipeline language
component implementations
model package
runtime interfaces
```

Do not bind these versions together.

A package may implement:

```text
transcription@1
```

while using:

```text
package-format@2
pipeline-ir@3
```

---

# 76. Compatibility Rules

Semantic interfaces SHOULD follow component-model-compatible versioning.

Pipeline graphs MUST declare required interface versions.

The resolver SHALL reject incompatible major versions unless adapters exist.

Adapters themselves MAY be ordinary components.

---

# 77. Model Aliases

Human-readable aliases MAY resolve to immutable IDs:

```text
openai/whisper-small
```

→

```text
cognition://openai/whisper-small@sha256:...
```

Applications concerned with reproducibility SHOULD pin hashes.

---

# 78. Repository Separation

Recommended repository boundaries:

```text
cognition
    core framework

cognition-components
    reference generic components

cognition-huggingface
    HF importer/compatibility

cognition-models
    registry metadata and verification definitions
```

Model artifacts themselves SHOULD remain in content-addressed storage rather than Git.

---

# 79. CLI

Initial commands:

```text
cognition inspect MODEL
cognition capabilities MODEL
cognition graph MODEL
cognition explain MODEL
cognition import huggingface MODEL
cognition compile PACKAGE
cognition verify PACKAGE
cognition test PACKAGE
cognition benchmark PACKAGE
cognition run PACKAGE CAPABILITY
cognition cache status
```

Convenience:

```text
cognition transcribe MODEL FILE
cognition generate MODEL PROMPT
cognition embed MODEL TEXT
```

---

# 80. Development Tooling

> **DESIGN PIVOT — 2026-09-01.** The `.cog` LSP is obsolete after
> the §13 pivot to WIT + wac. The Bytecode Alliance's existing WIT
> and wac tooling handles syntax, autocomplete, and type
> validation. The Cognition-specific overlay is much smaller: a
> **CMP-metadata lens** that renders capability contracts, artifact
> digests, resolver choices, and benchmark overlays on top of the
> stock wac editor experience. Below capability list retained as
> the target feature set for that lens.

A VS Code extension/lens SHOULD overlay CMP metadata on stock
`.wit` / `.wac` files inside a `.cognition` package.

Capabilities:

```text
component autocomplete           (from wac tooling)
type validation                  (from wac tooling)
graph visualization              (Cognition lens on wac's post-compose graph)
dependency navigation            (Cognition lens — TRI-aware)
artifact inspection              (Cognition lens — CMP-aware)
pipeline execution               (Cognition lens)
benchmark overlays               (Cognition lens)
```

The graph representation SHOULD also integrate with the planned VelaFlow/xyFlow visual editor.

---

# 81. Graph Visualization

> **DESIGN PIVOT — 2026-09-01.** Source data is now wac's
> post-composition graph (via the `wac-graph` Rust library's typed
> node/edge representation), not a bespoke IR walked from a `.cog`
> AST. Everything below still applies to the RENDER side; only the
> input source changes.

A pipeline should render naturally as:

```text
[Audio]
   │
[Decode]
   │
[Resample]
   │
[Whisper Features]
   │
[Encoder]
   │
[Generation]
   │
[Token Decode]
   │
[Transcript]
```

Ports SHALL derive from WIT types.

This directly solves the previously identified visual pipeline problem of determining what may legally connect to what.

---

# 82. Implementation Phases

## Phase 0 — Foundation

Implement:

```text
capability IDs
package manifest
package identity
artifact descriptors
generic graph IR
graph type system
```

Deliverable:

A hand-authored package can describe a typed pipeline.

---

## Phase 1 — Execution Graph

Implement:

```text
graph resolver
component invocation
model inference nodes
ORT runtime adapter
execution planner
```

Deliverable:

A manually packaged text classifier executes through Cognition.

---

## Phase 2 — Semantic APIs

Implement first capability interfaces:

```text
embedding
text classification
text generation
transcription
image classification
object detection
```

Deliverable:

```text
model.transcribe(...)
model.generate(...)
model.embed(...)
```

---

## Phase 3 — Processor Components

Implement/reuse:

```text
BPE
WordPiece
SentencePiece
image normalize
image resize
audio resample
Whisper log-Mel
softmax
NMS
```

Deliverable:

Common models can be represented without framework-specific code.

---

## Phase 4 — Generation

Implement:

```text
KV cache
autoregressive loop
samplers
logits processors
streaming
stop rules
```

Deliverable:

Decoder-only LLM package executes.

---

## Phase 5 — Hugging Face Import

Start with:

```text
BERT
Whisper
CLIP
ViT
one decoder-only LLM family
```

Deliverable:

```text
cognition import huggingface ...
```

creates valid packages.

---

## Phase 6 — Verification Registry

Implement:

```text
test-vector format
verification runner
verification receipts
registry publication
backend compatibility matrix
```

Deliverable:

Cognition distinguishes imported models from tested models.

---

## Phase 7 — JavaScript Compatibility

Implement:

```javascript
pipeline(task, model)
```

plus Transformers.js-style task aliases.

Deliverable:

Common Transformers.js examples require minimal source changes.

---

## Phase 8 — Static Composition

Compile pipeline dependency graphs into composed WebAssembly components where possible.

Deliverable:

```text
whisper-small-transcriber.component.wasm
```

exports the transcription WIT interface directly.

---

# 83. Initial Proof of Concept

Whisper SHOULD be the first serious vertical slice because it exercises almost every major abstraction:

```text
media input
preprocessing
multiple model graphs
autoregressive execution
KV/cache-like state
tokenization
postprocessing
semantic text output
```

Success criteria:

```text
audio → transcribe()
```

with:

* no Transformers.js dependency;
* no Python dependency;
* no model-specific branch in Cognition core;
* ORT backend;
* explicit inspectable graph;
* package-level test vectors;
* deterministic package identity.

---

# 84. Second Proof of Concept

BERT text classification.

This is deliberately simpler.

Success criteria:

```text
text → classify()
```

Pipeline:

```text
WordPiece
→ BERT
→ softmax
→ labels
```

Use it to validate that the architecture is not overfit to Whisper.

---

# 85. Third Proof of Concept

Decoder-only text generation.

Success criteria:

```text
prompt → streaming generated text
```

This validates:

```text
generation abstraction
KV state
sampling
streaming
tokenizer
backend independence
```

---

# 86. Acceptance Criteria

The first production-worthy framework release is complete when all of the following are true.

A developer can write:

```javascript
const model = await cognition.load(modelId);
const result = await model.transcribe(audio);
```

without knowing the inference engine.

The same model package can run through at least two Cognition runtime implementations without changing the semantic API.

A user can inspect exactly how `transcribe` is implemented.

A package can be content-addressed and reproduced.

Changing its tokenizer changes the semantic package identity.

An unsupported Hugging Face model fails with an explanation of the unresolved component rather than generic runtime failure.

A supported Hugging Face model can be converted into a standalone Cognition package.

The converted package can execute without Transformers.js.

Test vectors can prove that the complete pipeline works.

No model-family-specific code is required in Cognition core.

---

# 87. Architectural Constraints

The implementation team SHALL preserve these constraints unless explicitly revisited:

**Cognition core must not become a registry of model-family special cases.**

**Model-specific behavior must travel with the model package or referenced components.**

**Hugging Face conventions terminate at the importer boundary.**

**Semantic capability interfaces are the public abstraction.**

**Inference engines are implementation details.**

**WIT is the canonical component contract.**

**Pipeline edges are typed.**

**Package identity covers behavior, not merely weights.**

**Verification applies to the complete semantic pipeline.**

**Every automatically constructed pipeline must be inspectable.**

---

# 88. Key Design Decision

The most important design decision in this specification is that Cognition does not reproduce:

```text
Transformers.js knows how model X works.
```

Instead:

```text
model package X contains or references
the executable description of how X works.
```

This changes pipeline behavior from hidden framework knowledge into portable software architecture.

The distinction can be summarized as:

```text
Transformers-style system

model metadata
      +
framework conventions
      +
framework source code
      ↓
behavior
```

versus:

```text
Cognition

semantic package
      ↓
typed executable graph
      ↓
behavior
```

---

# 89. Final Target Architecture

The mature system should permit:

```text
cognition://openai/whisper-small@<hash>
```

to resolve to an artifact whose externally meaningful contract is simply:

```wit
export tegmentum:cognition-audio/transcription;
```

Internally it might contain:

```text
FFmpeg audio decoder
resampler
Whisper feature extractor
ONNX encoder
ONNX decoder
generation component
tokenizer
postprocessor
```

but none of those implementation details leak into the caller.

Likewise, swapping:

```text
ORT encoder
```

for:

```text
TVM encoder
```

does not change the semantic model interface.

Ultimately Cognition should make this possible:

```text
Application:
    "transcribe this"

Model package:
    "I implement transcription"

Cognition:
    "I can prove the interfaces compose."

WasmOS:
    "I will determine how to execute it."
```

That is the desired abstraction boundary.

---

# 90. Implementation Directive

Do not begin by cloning the Transformers.js class hierarchy.

Begin by implementing:

```text
1. semantic capability identifiers and WIT
2. Cognition Model Package manifest
3. typed graph IR
4. generic component/model invocation nodes
5. ORT runtime adapter
6. graph inspection
7. Whisper vertical slice
8. package verification
9. Hugging Face Whisper importer
```

Only after this vertical slice works should convenience APIs such as:

```javascript
pipeline(...)
AutoModel
AutoProcessor
```

be considered.

Those APIs are compatibility surfaces.

They are not the architecture.

The architecture is:

> **typed semantic capabilities implemented by explicit, inspectable, content-addressed executable component graphs.**
