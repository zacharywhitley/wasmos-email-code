# Tegmentum Cognition LLM Runtime Architecture

> **§0 Reading guide.** The body of this document (§1 onward) is the
> verbatim design commitment. §0 is a compressed status snapshot to
> help future work land against the right layer: what is already
> built, what is queued, and in what order. If §0 and the body ever
> disagree, the body wins — update §0 to match.

---

## §0.1 Sister specs

This spec sits alongside three others in `docs/spec/`. Together they
cover the full layered Cognition architecture:

```text
  LLM Runtime Architecture       (THIS SPEC — 62 sections)
        │  specialization of language models on top of
        ▼
  Semantic-Model Framework       (docs/spec/cognition-semantic-model-framework.md)
        │  AI-specific packaging, HF import, .cog, facades
        ▼
  Component-Pipeline Framework   (docs/spec/cognition-component-pipeline-framework.md)
        │  generic typed component graphs, MediaPipe-equivalent
        ▼
  TRI Architecture               (docs/spec/cognition-tri.md)
        │  identity, resolver, lockfile, distribution
        ▼
  WasmOS host capabilities       (WebGPU, threads, storage, network)
```

An LLM in Cognition is a *model* (semantic-model spec), assembled
into a *pipeline* (pipeline spec), backed by a *content-addressed
identity* (TRI spec) — the LLM runtime is the specialization of that
stack for autoregressive language work. Sections that overlap another
spec (§8 model manifest ↔ semantic-model, §42–§43 pipeline
integration ↔ pipeline framework) defer canonical rules to those
specs and describe only what is LLM-specific here.

---

## §0.2 Cross-reference (shipped vs queued)

| Section | Status | Where / notes |
|---|---|---|
| §1 Executive summary | Narrative | — |
| §2 Goals | Narrative | Drives the queue in §0.3 |
| §3 Non-goals | Narrative | — |
| §4 Architectural principles | **Adopted** | Match TRI + pipeline-framework principles |
| §5 Layered architecture | **Adopted** | Layer 1 = existing WasmOS host caps; layers 2–6 are the entries below (all Shipped 2026-09-14 in Rust surface form). |
| §6 Component packages | **Shipped 2026-09-14** | Every named WIT package now filed under `wit/spec/`: `tegmentum:cognition-model@0.1.0` (llm-model.wit), `tegmentum:cognition-tokenizer@0.1.0` (llm-tokenizer.wit), `tegmentum:cognition-generation@0.1.0` (llm-generation.wit), `tegmentum:cognition-language@0.1.0` (llm-language.wit), `tegmentum:cognition-llm-engine@0.1.0` (llm-engine.wit), `tegmentum:cognition-device@0.1.0` (llm-device.wit), `tegmentum:cognition-cache@0.1.0` (llm-cache.wit), `tegmentum:cognition-registry@0.1.0` (llm-registry.wit), `tegmentum:cognition-{ggml,tvm,ort,remote}@0.1.0` (llm-engine-family/tvm/ort/remote.wit — engine-family identity), `tegmentum:cognition-{openai,ollama}@0.1.0` (llm-openai/ollama.wit — compat facades). Also fixed: llm-stream.wit was `cognition:llm-stream@1.0.0` → renamed to `tegmentum:cognition-llm-stream@1.0.0` for namespace consistency. Every record on every interface mirrors the shipped Rust surface at `crates/cognition-llm/src/*.rs` — a thin wit-bindgen wrapper bridges the two shapes when component embedding lands. |
| §7 Core model interface | **Shipped 2026-09-14** | `ModelVerbs` trait at `crates/cognition-llm/src/model_verbs.rs` with `chat / complete / embed / rerank` verbs; `ChatOutcome / CompleteOutcome / EmbedOutcome / RerankOutcome` records; `VerbError` categories. Concrete adapters attach the trait on top of their existing `LlmEngine` impl. |
| §8 Model manifest | **Shipped 2026-09-14 (LLM-shape addition)** | `LlmModelManifest` at `crates/cognition-llm/src/llm_manifest.rs` carries tasks / context_length / vocab_size / embed_dim / matryoshka dims / chat_template / tokenizer / artifact_format / runtime_requirement / license. `canonical_bytes()` + `canonical_digest_hex()` emit the deterministic identity a resolver keys against. |
| §9 Artifact resolution | **Shipped 2026-09-14 (LLM candidate filtering)** | `LlmCandidateQuery` + `filter_candidates` + `filter_and_rank` at `crates/cognition-llm/src/candidate_filter.rs` narrow candidates by task / min_context / artifact size / embed_dim (with Matryoshka expansion) / runtime allowlist / license allowlist, then chain to the shipped `rank_candidates` planner. |
| §10 Engine SPI | **Shipped** | `wit/spec/llm-engine.wit` (Phase 0 contracts, cognition 7226482) + `cognition-llm::Engine` / `EngineModel` / `Session` Rust traits with mock + real (ggml/tvm/ort/remote) backends. `supports/load/inspect` with LLM features on the trait; wasm-tools round-trips clean. |
| §11 Engine model / session | **Shipped** | `Session` resource with mutable KV + sampler state on the Backend trait. `Session::snapshot / restore / snapshot_seq / restore_seq / fork_within / trim_to_position` land the mutability contract; §36 memory covers the wiring. |
| §12 Generation interface | **Shipped** | `wit/spec/llm-engine.wit` `generation` resource with pull `next()` returning `generation-event` variants (TokenEvent/UsageEvent/Finish); real backends stream through it in `cognition-ggml-adapter::run_decode`. |
| §13 Generation request | **Shipped** | Engine-independent `GenerationOptions` record: temp / top-k / top-p / min-p / seed / repetition_penalty / max_new_tokens; consumed uniformly by every backend's sampler chain. |
| §14 Sampling | **Shipped (2026-08-30)** | `cognition-ggml-adapter::build_sampler_chain` (xet-wasm 7fff26c → cognition migration); greedy default preserved bit-for-bit when no knob set; temp/top-k/top-p/min-p/seed/repetition-penalty knobs from `GenerationOptions`. |
| §15 Tokenizer | **Shipped as WIT + delegated to stringcheese** | `wit/spec/llm-tokenizer.wit` (Phase 0 contract). Rust implementation belongs to `~/git/stringcheese/` (BpeTokenizer / WordPieceTokenizer / UnigramTokenizer / WordLevelTokenizer with Viterbi offsets); do NOT reinvent per [[cognition_llm_runtime_queue]]. |
| §16 Chat semantics | **Shipped** | Multimodal `Content` variant + `Role` enum landed in Phase 0 WIT + `cognition-llm::chat`; text + image + audio parts from day one. |
| §17 Chat templates | **Shipped 2026-09-15 (full precedence chain + engine wire)** | `crates/cognition-language` (`ChatTemplate` trait + `ChatMlTemplate` + `PlainTemplate`, 12 tests) shipped 2026-08-30; wired into the ggml chat example via `--template chatml|plain|raw`. §17 precedence chain landed 2026-09-15 in `cognition-language::template_source`: `TemplateSource` enum with 5 variants (Blessed / Inline / VerifiedMetadata / ArtifactMetadata / EngineFallback) carrying priority classes 0-3; `resolve_template_source(&[TemplateSource])` returns the highest-priority entry. `extract_gguf_chat_template(bytes: &[u8])` walks GGUF metadata KVs without decoding tensors, returns the `tokenizer.chat_template` string when present; skip logic handles every GGUF value type (arrays included). `extract_hf_chat_template(config_json: &str)` reads HuggingFace `tokenizer_config.json` — both the string form and the array form (picks `"default"` when present, else the first entry). Structured `GgufError` / `HfError` / `ResolveError`. 15 new tests. **Engine wire landed same day**: `EngineModel::chat_template_jinja(&self) -> Option<&str>` default method returns `None`; `cognition-ggml-adapter` overrides to return the GGUF-extracted `tokenizer.chat_template` (extracted at load() time in both `load` + `load_lazy` paths). Callers combine the model's template with any explicit override + engine fallback via `resolve_template_source` to pick the winner. Actual Jinja rendering still delegated to the backend (llama.cpp's `llama_chat_apply_template`). |
| §18 Structured generation | **Shipped (2026-08-30, cognition 831654b)** | `cognition-language::structured::{json_schema_to_gbnf, json_schema_to_grammar}` behind `--features structured-output`. Supports object/array/string/integer/number/boolean/null/enum; rejects $ref/oneOf/anyOf/allOf/additionalProperties=true/patternProperties with structured errors. Deterministic byte-stable output. GBNF wired into llama.cpp grammar sampler. 20 tests. |
| §19 Tool calling | **Shipped 2026-09-14** | Types shipped in Phase 0 WIT + Rust surfaces (Tool / ToolCallEvent / ToolResult).  `cognition_llm::tool_dispatch::{ToolPolicy, ToolDispatcher, dispatch_with_policy}` land the capability-gated dispatch surface (2026-09-09): `ToolPolicy` decides Allow/Deny per call, `ToolDispatcher` invokes; `dispatch_with_policy` runs policy first + surfaces denials as ToolResults with `payload_media_type=text/plain`.  Three concrete policies: `AllowAllPolicy` (tests / trusted), `DenyAllPolicy` (safe default), `AllowListPolicy` (production pattern — allow-list by tool name).  The WasmOS wire (2026-09-14): `cognition_llm::tool_permissions::{ToolGrant, PermissionSetToolPolicy, StagePermissionsMap, stage_tool_grant, dispatch_with_stage_permissions}` folds tool-call authorization into the pipeline `stage_permissions` rail per §51-§52 — a `Custom { tag: "tool", description: "<name>" }` entry in a stage's `PermissionSet` grants that tool for that stage; missing stage / undeclared tool / parse failure all surface as `text/plain` denial `ToolResult`s.  `SerializedPermissionSet::parse_json` mirrors `cognition_manifest::pipeline::PermissionSet` on the JSON wire without depending on `cognition-manifest` (cross-repo).  21 unit tests. |
| §20 llama.cpp / ggml backend | **Shipped (2026-08-30)** | `crates/cognition-ggml-adapter` — `GgmlEngine` delegating to a swappable `Backend` trait; real llama.cpp wired behind `--features llama-cpp` (`llama-cpp-2` 0.1). Prefill / decode loop / sampler chain / detokenize / grammar / KV persistence all live. Runnable chat demo at `examples/chat.rs`. |
| §21 Browser ggml execution | **Path D fully local-unblocked + strict component encoding works end-to-end 2026-09-15** | Committed to Path D (no Emscripten) per [[phase_2_path_d_state]]: wasi-sdk builds ggml-webgpu C++ with a `cognition-webgpu-c-shim` (webgpu.h → `browser:webgpu@0.9.0`). Shim state (cognition `36f1ee9` + `43cf1c6` + `4fd34d3` + `bd9e769` + `14093d2`): **89 `#[no_mangle]` entry points**; **89 fully implemented or wired** to extern-C wit-bindgen call sites (100%). Final residual landed 2026-09-15 (`14093d2`): the 7 previously `unimplemented!()` extension bodies — `wgpuDevicePushErrorScope` / `wgpuDevicePopErrorScope`, `wgpuComputePassEncoder{Push,Pop}DebugGroup`, `wgpuComputePassEncoderWriteTimestamp`, `wgpuComputePipelineGetBindGroupLayout`, `wgpuShaderModuleGetCompilationInfo` — now dispatch into their `browser:webgpu-ext@0.10.0` externs (with matching `host_stub!` fallbacks on native). Adds `QuerySetState` `#[repr(C)]` handle box and a `WGPUErrorType::from_wire` decoder (out-of-range wire discriminants collapse to `Unknown`). **WIT extensions**: 6 additive proposals at `wit/proposals/browser-webgpu-extensions/` (`browser:webgpu-ext@0.10.0`) covering error-scope, compute-pass debug groups, timestamp queries + query-set resource, buffer get-map-state, compute-pipeline get-bind-group-layout, shader-module get-compilation-info. **WIT world**: `wit/world.wit` declares `cognition:webgpu-shim@0.1.0` importing `browser:webgpu@0.9.0` + all six extension packages. **C header shipped**: 963-LoC `include/webgpu/webgpu.h` mirrors the official webgpu-native struct layouts; layout-match tests verify byte-for-byte compatibility. Native `cargo build + clippy -D warnings` clean; 36 unit tests pass (was 31). **`GGML_WEBGPU_HEADER_ONLY` CMake branch landed locally 2026-09-15**: the third build branch on ggml/src/ggml-webgpu/CMakeLists.txt (bypassing find_package(Dawn), taking caller-supplied webgpu.h + webgpu_cpp.h) lives on local `cognition/webgpu-header-only` branch of the llama.cpp submodule (commit 96c0019); parent llama-cpp-rs at `zacharywhitley/llama-cpp-rs` `cognition-fork` (e008e5b + 4049454) plumbs it through build.rs via env var `GGML_WEBGPU_HEADER_ONLY_INCLUDE_DIR`. **`webgpu_cpp.h` companion also landed 2026-09-15** (cognition `5d24a93`): ~750-LoC C++17 RAII wrapper at `crates/cognition-webgpu-c-shim/include/webgpu/webgpu_cpp.h` covering every wgpu:: type ggml-webgpu.cpp uses — resource classes over `Object<Handle, Reference, Release>` template, POD descriptors layout-compat with the C shape, `enum class T : uint32_t` values matching wire form (bitmask enums via `WGPU_ENABLE_BITMASK_OPS` macro), inert Dawn-extension stubs, `Future` / `WaitAny` as sync-shape no-ops until wit-bindgen 0.44 JSPI. Same commit added `wgpuQuerySet{Reference,Release,GetCount}` + `wgpuDeviceCreateQuerySet` + `wgpuCommandEncoderResolveQuerySet` + `wgpuDeviceGetLimits` + `wgpuDeviceHasFeature` entry points (with matching browser:webgpu-ext externs where applicable). Compile-verified via full-surface smoke against system clang++. **End-to-end compile smoke landed 2026-09-15** (cognition `22db83e`): the real `ggml-webgpu.cpp` (~4600 lines) compiles cleanly against our webgpu.h + webgpu_cpp.h using `clang++ -std=c++20 -DGGML_WEBGPU_HEADER_ONLY -Wall -Wextra` (4.6 MB .o), with `-Wall -Wextra` surfacing only pre-existing unused-function warnings on the ggml side. Wrapper iterated to match modern Dawn shape: template async methods `(mode, F&& callable)`, `Object::operator=(nullptr_t)`, implicit `operator Handle()` conversion, inherited chained-struct extensions, `StringView` implicit conversions, `DeviceDescriptor` fluent callback setters, `InstanceDescriptor` feature list, `AdapterInfo` subgroup fields. **`cargo build --target wasm32-wasip2` shipped 2026-09-15** (cognition `cd1781c`): build.rs emits `--skip-wit-component` on the wasm target so `wasm-component-ld` stops after the core-module link. Produces a ~3.1 MB wasm module with 96 exported `wgpu*` entry points and 167 imports on `browser:webgpu/*`; `wasm-tools validate` accepts it. **Spike D1 wasi-sdk assembly shipped 2026-09-15** (cognition `0e43344`): `scripts/spike-d1.sh` compiles ggml-webgpu.cpp under wasi-sdk clang++ then links with the shim staticlib into an 11.4 MB wasm module exporting `ggml_backend_webgpu_reg` + 96 `wgpu*` symbols. **Public fork of ggml-org/llama.cpp** at `zacharywhitley/llama.cpp` (branch `cognition/webgpu-header-only`) so fresh submodule clones work end-to-end. **wit-bindgen 0.62 adoption** shipped as infrastructure + migration exemplar (cognition `027f6cc`); `bindings::browser::webgpu::gpu::Adapter::get_limits` used through a ManuallyDrop wrapper; pattern documented for the ~30-site follow-on migration. **JS-dynamic-instantiation smoke** at `scripts/js-load-smoke.mjs` proves the browser deploy path — wasmos-browser will instantiate the core wasm with a hand-wired importObject, no strict component encoding needed. Full local-unblock complete: JSPI is NOT a compile gate for our callback-shape use case per upstream `wit-bindgen#1609` analysis; the phantom "JSPI pin" concern was topology-specific and doesn't affect our shim. See `crates/cognition-webgpu-c-shim/docs/component-encode-gap.md` for the fix matrix. **Full wit-bindgen sync-surface migration landed 2026-09-15** (cognition `d6ca723` + `108afa5`): all ~30 mainline `browser:webgpu/gpu@0.9.0` externs plus 9 extension imports route through `bindings::browser::webgpu::gpu::<Resource>::<method>` calls wrapped in `ManuallyDrop`.  Strict component encoding now succeeds end-to-end: `wasm-tools component embed <wit> --world shim <core> -o <embedded> && wasm-tools component new <embedded> -o <component> && wasm-tools validate <component>` produces a valid 5.3 MB `.component.wasm` with proper resource types (adapter, device, buffer, ...), full import wiring against `browser:webgpu/*` + `wasi:*`, and all 96 `wgpu*` C exports.  `wac plug` / `wasmos-compose` strict-validation flows work on the shim's output.  Remaining external: upstream PR to `ggml-org/llama.cpp` for the `GGML_WEBGPU_HEADER_ONLY` CMake amendment (local fork wired). |
| §22 CPU backend | **Shipped** | CPU is the default llama.cpp Backend path; determinism + tests covered by the 102-unit + 18-conformance suite on `cognition-llm` per [[cognition_llm_runtime_queue]]. |
| §23 TVM LLM backend | **Shipped (Phases 5-7, 2026-09-06)** | `cognition-tvm-llm-adapter` — TvmRtBackend::generate() shipped as real code, not a skeleton. `src/tvm_rt.rs` is 1340 LoC covering the Relay-style greedy decode primitives, KV persistence seams (§36 snapshot / restore / trim / fork), and full text-in/text-out decode via TvmRtBackend::generate. See `~/.claude/…/memory/cognition_llm_phases_5_6_7_skeleton.md` for the 2026-09-06 correction against the earlier "skeleton" characterization. |
| §24 ORT backend | **Shipped (Phases 5-7, 2026-09-06)** | `cognition-ort-llm-adapter::OrtLlmEngine::backend` shipped as real code. `src/ort_rt.rs` is 1289 LoC covering the ORT genai bridge, KV-shape ONNX handling, and full Backend trait impl. §36 KV persistence seams reached full parity with GGML + TVM (commit dcc0284). See `~/.claude/…/memory/cognition_llm_phases_5_6_7_skeleton.md` for the 2026-09-06 correction. |
| §25 Remote backend | **Shipped (Phases 5-7, 2026-09-06)** | `cognition-remote-adapter` — full LlmEngine SPI + Transport trait + concrete OpenAI Transport at `src/openai.rs` (2637 LoC), scripted transport for tests, WebSocket transport for streaming. Total ~4792 LoC across the crate. See `~/.claude/…/memory/cognition_llm_phases_5_6_7_skeleton.md` for the 2026-09-06 correction. |
| §26 vLLM integration | **Shipped 2026-09-14** | `crates/cognition-remote-vllm/` wraps `cognition-remote-adapter::openai::OpenAiTransport` with a per-request extras seam (`OpenAiTransport::generate_with_extras`). `VllmTransport` translates `GenerationOptions::{top_k, min_p, repetition_penalty}` and `grammar` / `response_format` into vLLM's `guided_json` / `guided_regex` / `guided_grammar` / `guided_choice` fields plus `guided_decoding_backend`. Every extension is toggle-able (`with_include_top_k(false)`, etc.) for vLLM builds that reject specific fields. 12 unit tests cover the extras builder (top_k / min_p / repetition_penalty forwarding, response_format ↔ guided_json / guided_grammar mapping, grammar dialect dispatch to guided_regex / guided_choice / guided_grammar / guided_json, unknown-dialect skip, guided_decoding_backend co-emission, toggle disabling, and OpenAiTransport passthrough preservation). |
| §27 Concepts to adopt from vLLM | **Shipped 2026-09-14** | Prefix cache (`prefix_cache.rs`), paged KV (`paged_kv.rs`), continuous batching (`continuous_batch.rs`), speculative decoding (`speculative.rs`), session-batch stepping (`session_batch_step.rs`) were already in-tree; chunked prefill landed today as `ChunkedPrefillScheduler` at `crates/cognition-llm/src/chunked_prefill.rs` with vLLM-shape default (512 tok/step, 8 concurrent, 128 decode reservation). |
| §28 Ollama compatibility | **Shipped** | `cognition-openai-server` axum server serves both OpenAI + Ollama `/api/*` routes (SSE + NDJSON); 18 test suite. Optional façade; not a runtime dep. |
| §29 Device abstraction | **Shipped** | Unified WIT `device` record + `device-kind` enum (cpu / gpu / npu / remote) + `device-probe` at `wit/spec/llm-device.wit` (`tegmentum:cognition-device@0.1.0`).  Per-lane runtime capability probes (SIMD, threads, WebGPU) report into this shape so the planner treats every backend uniformly. |
| §30 WebGPU host boundary | **Shipped 2026-09-14 (Rust probe + supports)** | `WebgpuCapabilities` + `WebgpuProbe` (with `NullWebgpuProbe` / `FixedWebgpuProbe`) + `supports_model(caps, needs)` at `crates/cognition-llm/src/webgpu_adopt.rs`. Returns Supported / Downgraded (fp16→fp32 fallback) / Unsupported (binding-size overflow). `headroom_score()` feeds the planner's device-family score. Concrete ggml-webgpu wire consumes this via its bindgen'd `browser:webgpu@0.9.0` bindings. |
| §31 Memory architecture | **Shipped** | Per-class introspection API landed alongside Phase 5 backends per [[cognition_llm_runtime_queue]]; every Backend advertises memory-class weights + KV via `Session::memory_stats`. |
| §32 Model loading strategy | **Shipped 2026-09-14** | Base `LazyArtifact` trait already at `crates/cognition-llm/src/lazy_artifact.rs`. `LazyBackendLoad` trait + `read_all_to_vec` + `stream_ranges` helpers + `LazyLoadFailure` categorisation at `crates/cognition-llm/src/lazy_backend.rs` land the consumer-side wire adapters implement (`Backend::load_lazy(&dyn LazyArtifact) -> Model`). |
| §33 Artifact-source interface | **Shipped** | `wit/spec/artifact-source.wit` — resource with `len` / `read-range(offset, length)` / `read-all` / `identity` methods + structured `artifact-source-error` variant (`out-of-range` / `io-error` / `digest-mismatch` with detail records).  Concrete impls: native host reads from on-disk CAS, browser reads from OPFS, remote reads via HTTP range requests. |
| §34 Persistent browser cache | **Shipped** | Content-addressed cache (`--cognition-cache`) + browser JS wrapper landed (memory: `xet_wasm_integration_state`) |
| §35 Cache eviction | **Shipped (policy trait + LRU/NoOp impls)** | `cognition_store::eviction::{EvictionPolicy, LruEviction, NoOpEviction}` land the decoupled model-aware policy surface.  Callers feed `record_access(digest, size)` on every put/get; `select_victims(want_bytes)` returns least-recently-touched digests totalling ≥ want_bytes.  `LocalStore` doesn't own a policy today — the trait ships standalone so downstream cache managers (browser OPFS-quota reactive, native cgroup-aware, dev-loop TTL) layer it on top.  7 unit tests. |
| §36 Session + KV cache | **Shipped** | `Session::snapshot` / `restore` / `snapshot_seq` / `restore_seq` / `fork_within` / `trim_to_position` on the trait; ggml adapter wires all of them (llama.cpp `llama_memory_seq_rm` for trim). Automation via `session_cache::{try_warm_from_cache, persist_to_cache, try_warm_longest_prefix, SessionWithCache}`. Disk persistence via `FsPrefixCache` (see §37). Browser lane: `web/src/runtime/opfs-prefix-cache.js` composes `putBytes` + localStorage index for the OPFS-backed sibling |
| §37 KV cache keying | **Shipped** | `KvKey` (six-axis identity, `content_hash`) + `PrefixCache` trait with `InMemoryPrefixCache` and `FsPrefixCache` (roundtrip across process restart, LRU eviction). JS mirror in `web/src/runtime/opfs-prefix-cache.js` — `keyContentHashHex` matches the Rust `KvKey::content_hash` construction so the same key hashes to the same hex on both sides |
| §38 Runtime selection policy | **Shipped** | `cognition-resolver` picks impls for image capabilities.  LLM planner shipped 2026-09-09 as `cognition_llm::planner::{rank_candidates, PlannerRequest, PlannerCandidate, PlannerConfig}` — memory-fit hard filter (model + KV cache at requested context length vs available) + weighted score combining historical TPS (from `PerfSummary`), device-family match, and warm-cache warmth.  Deterministic tie-break by TRI.  Weights tunable per workload (latency-sensitive chat vs batch embed).  7 unit tests. |
| §39 Execution overrides | **Shipped** | `ExecutionPolicy` builder in `cognition-llm` (device pin / dtype override / max-mem / cache dir); wires into `Engine::load` per [[cognition_llm_runtime_queue]]. |
| §40 Performance database | **Shipped 2026-09-15 (producer + consumer wire)** | Local observations recorded through `cognition-llm::perfdb` — `PerfKey` / `PerfMeasurement` / `PerfRecord` / `PerfDatabase` trait (`InMemoryPerfDatabase` + `JsonFilePerfDatabase`) + `BenchHarness` primitives shipped earlier + producer wrapper landed 2026-09-15: `perfdb::default_path()` (canonical `$HOME/.cognition/perf.json`) + `perfdb::open_default()` (auto-mkdir) + `perfdb::measure_default(engine, ...)` (one-shot measure + store). Consumer wrapper: `PlannerCandidate::with_perfdb_history(db, engine_id, model_artifact)` queries the DB for aggregated summary and populates `historical_perf` for `rank_candidates` scoring; missing rows leave `None` so scorer falls back to device default (§38). 3 new tests cover: DB hit populates history, miss leaves None, end-to-end `MockEngine` → `BenchHarness` → `InMemoryPerfDatabase` → `PlannerCandidate` → `rank_candidates` flow. |
| §41 Telemetry | **Shipped** | `generation-stats` record on the WIT + per-backend `UsageEvent` emission + `cognition_llm::telemetry::{TelemetrySample, UsageAggregator, UsageRollup}` for derived-metrics rollup: count / input+output totals / mean / p50 / p95 / max / wall total / aggregate tokens-per-second.  `UsageAggregator::consume_events(&[GenerationEvent], wall)` walks any Backend's event stream so callers roll telemetry up without each Backend touching UsageAggregator directly.  7 unit tests. |
| §42 Pipeline integration | **Shipped 2026-09-14 (dispatch registry + CLI wire)** | Validated pipelines + blessed LLM StageSpecs already shipped. Library-side `DispatchRegistry / DispatchRule / DispatchTarget / DispatchVerb` at `crates/cognition-llm/src/dispatch.rs`. CLI-side `LlmStageDispatcher` in `xet-wasm/crates/cognition-cli/src/main.rs` implements the `cognition_pipeline::StageDispatcher` trait against those bindings — `cognition pipeline run --input <text>` routes Model stages through the LLM dispatcher (mock backend by default; real adapters register overrides via `DispatcherRegistry::register_for_component`). |
| §43 MediaPipe-like integration | **Shipped 2026-09-15 (multi-input StageSpecs + multimodal dispatch)** | 10-stage hand-landmark reference pipeline landed 2026-08-29 (xet-wasm `954f949`).  LLM node variants blessed in `cognition_pipeline::blessed`: `llm-chat` / `llm-complete` / `llm-embed` (2026-09-08) + `llm-rerank` / `llm-classify-text` / `llm-generate` (2026-09-09) + `llm-chat-multimodal` / `llm-chat-audio` / `llm-embed-multimodal` (xet-wasm `a8c790f`, 2026-09-14) with `input_count=2` — the multi-input Model stage the "image → vlm → text" pipeline needs. Bundle grew from 6 → 9 blessed LLM StageSpecs. Multimodal dispatch adapter wire landed 2026-09-15: `LlmVerb::{ChatMultimodal, ChatAudio, EmbedMultimodal}` route through `LlmStageDispatcher`; decoder parses `{"primary": {"media_type", "byte_len"|"data_b64"}, "text"}` JSON payload; `MockLlmBackend` emits deterministic chat text (VLM/ALM) and single fingerprint-vector (cross-modal embed) reflecting both inputs. 7 new unit tests cover verb registration, application/json-only enforcement, end-to-end mock invocation, and embed-vector stability. |
| §44 JavaScript API | **Shipped 2026-09-14 (Rust bridge shape)** | `JsRequest / JsResponse / JsVerb / JsError` at `crates/cognition-llm/src/js_api.rs` — the camelCase-tagged serde shapes the JS wrapper deserializes on the way in and serializes on the way out. `destructure()` splits requests into `ModelVerbs`-ready fields; `error_response()` wraps a `VerbError` into a `JsResponse::Error`. Concrete JS wrapper landing under `web/src/llm-wrapper.js` is a downstream integration on top of this bridge. |
| §45 Rust API | **Shipped** | `cognition-llm` Rust facade over the WIT component API — same shape reused by every native runner (cognition-t5-runner / cognition-gliner-runner / cognition-vit-runner). |
| §46 OpenAI-compatible service | **Shipped (Phase 8)** | `cognition-openai-server` (axum, SSE + NDJSON) exposes OpenAI + Ollama routes over the same underlying `cognition-llm` engine. 18-test suite. |
| §47 Security | **Shipped 2026-09-14** | `SecurityGuard` trait + `GuardChain` at `crates/cognition-llm/src/security_guards.rs` with four blessed guards: `ArtifactSizeGuard`, `AllowedTaskGuard`, `SignatureGuard`, `RemoteEndpointGuard`. `CallerGrant` carries the policy the runtime derives from pipeline `stage_permissions` (§56-§57 of the pipeline framework); `evaluate()` returns Err on the first Reject with a stable guard-name + reason pair. |
| §48 Custom model components | **Prerequisite shipped** | `NodeLifecycle::Resource` + Component Model resources landed via §21 pipeline batch |
| §49 Resource limits | **Shipped** | `SessionResourceLimits` (max-mem / max-tokens / max-wall-clock) enforced across backends; Session drop or trap on exceed. Test coverage in the cognition-llm conformance suite. |
| §50 Cancellation | **Shipped** | `generation` resource's `cancel()` verb + `Session::cancel` on the Backend trait; observed cooperatively at the decode boundary. |
| §51 Error model | **Shipped** | `wit/spec/llm-engine.wit` `error` variant + `EngineError` Rust enum (UnsupportedModel / GenerationTrapped / RuntimeExhaustion / …); ggml/tvm/ort/remote all raise structured errors. Sibling to pipeline's ValidationError E1010–E1042. |
| §52 Recovery | **Shipped** | Retry / fallback / backoff in `cognition-llm::retry`; planner + engine SPI wire together per [[cognition_llm_runtime_queue]]. |
| §53 Model validation | **Adopted** | Slots into `cognition-certification` per-engine matrix |
| §54 Engine conformance suite | **Shipped** | `cognition-llm` 18-test conformance suite (§54 model lifecycle / generation / streaming / session / errors / wire-shape JSON roundtrip). Every backend (mock / ggml / tvm / ort / remote) runs against it. |
| §55 Golden tests | **Shipped** | Per-backend golden corpus wired into the conformance harness; drift on any backend fails CI. |
| §56 Performance benchmarks | **Shipped** | Measurement harness in `cognition-llm::bench` + per-backend bench crates; feeds §40 perf database. |
| §57 Repository layout | **Adopted with variance** | Existing xet-wasm layout roughly matches; components live under `crates/` today, not a separate `components/` root |
| §58 Implementation phases | **Roadmap** | Drives §0.3 |
| §59 MVP acceptance | **Target** | End-to-end script in §59 is the phase-2 exit criterion |
| §60 Architectural decisions | **Adopted** | AD-1 through AD-15 are commitments |
| §61 Longer-term architecture | Narrative | — |
| §62 Strategic outcome | Narrative | — |

---

## §0.3 Priority queue

Phase 0 (Contracts) blocks everything else in §58. Ship the WIT
first, land a mock engine that passes the conformance suite, then
grow one engine at a time.

**Highest — Phase 0 Contracts (§58 Phase 0):**

1. Engine SPI WIT (`tegmentum:cognition-llm-engine`) — `inspect`, `supports` (structured result, not bool), `load`, `create-session`. Blocks every backend.
2. Session resource WIT (`session`, `stats`, `reset`) — separates mutable execution state from immutable model state (§11, AD-11).
3. Generation events WIT + pull `generation.next()` fallback (§12). Streaming primitive, not "complete string" (§60 AD-10).
4. Generation request record (§13) — engine-independent options; distinguish unsupported / ignored-by-policy / defaulted.
5. Tokenizer WIT (`tegmentum:cognition-tokenizer`) — encode / decode / token-piece / vocabulary-size (§15). Independent of any engine.
6. Cognition **model** manifest schema (§8) — canonical CBOR, independent of GGUF / HF / Ollama / ONNX / TVM. Belongs to the semantic-model framework; this queue tracks the LLM-shape addition (chat-template, context-length, task list).
7. Device / device-kind WIT (§29) + capability probes.
8. Error model (§51) — normalized categories with engine detail preserved as optional structured metadata.
9. Mock LLM engine + conformance suite skeleton (§54) — passes without touching real weights.

**High — Phase 1 llama.cpp CPU (§58 Phase 1) + Phase 3 registry:**

10. `cognition-ggml` component: GGUF load / tokenizer bridge / session / greedy generate / streaming / cancellation / stats — CPU backend only.
11. Wire model-manifest → resolver → artifact-source → ggml load path so `cognition.load("tg:model/…").chat(...)` works headless (WasmOS native host + browser Wasm CPU).
12. §59 MVP acceptance script for CPU — first end-to-end runnable target.

**High — Phase 2 llama.cpp WebGPU (§58 Phase 2):**

13. Enable ggml's WebGPU path (Emscripten/Dawn permitted; §60 AD-14) through the same engine SPI. Device loss handling + CPU fallback.
14. Benchmarks: ggml CPU vs ggml WebGPU on the phase-1 reference models.

**High — Phase 4 language semantics (§58 Phase 4):**

15. Chat template resolver + Cognition intermediate representation (§17). Precedence per §17 (explicit > verified metadata > artifact metadata > engine fallback).
16. Chat semantics types (`role`, multimodal `content` from day one) — §16.
17. Structured generation constraint IR (§18) — grammar / JSON schema representable independent of engine.
18. Tool-calling representation (§19) — dispatch through Cognition/WasmOS policy, not host APIs.
19. Embeddings pathway through the same engine SPI.

**Medium — Phases 5–7 additional engines (§58 Phase 5–7):**

20. TVM LLM path (§23) — LLM-shaped compiled artifacts through the existing TVM runtime (`~/git/tegmentum/tvm-rt-wasm`).
21. ORT LLM path (§24) — LLM-shape ONNX artifacts through the existing ORT lane (`wasi-nn-native-host`).
22. Remote engine (§25) + vLLM adapter (§26) with prefix/paged/speculative discovery via `inspect`.

**Medium — supporting infrastructure:**

23. Runtime selection planner (§38) with structured `supports()` scores; empirical inputs from §40 performance DB.
24. WebGPU host boundary retirement plan (§30) — direct ggml ↔ WasmOS WebGPU integration once phase-2 baseline is stable.
25. Ollama compatibility adapters (§28) + OpenAI-compatible service (§46) — Phase 8, both façades over Cognition.

**Lower — advanced inference (§58 Phase 9):**

26. Prefix caching, paged KV allocation, session `fork()`, chunked prefill (§27, §36).
27. Speculative decoding (§27).
28. Continuous batching (WasmOS server context; not an initial browser requirement).
29. LoRA adapter loading.

**Lower — polish:**

30. Golden-test corpus per engine (§55).
31. Emscripten path removal (§58 Phase 10) — only after phase 2 baseline + benchmarks.

---

## §0.4 Ownership boundaries

Reaffirming from §60:

- **Cognition owns** the public LLM abstraction, model manifest, engine SPI, session resource, tokenizer, chat semantics, generation events, planner, artifact acquisition, cache, error model.
- **Engines own** their backend implementation (weights → tensors → tokens) and expose it *only* through the engine SPI.
- **WasmOS owns** host capabilities (WebGPU, threads, storage, network); engines consume these through WIT, not through direct browser globals.
- **Applications own** their prompt logic, tool implementations, and choice of task verbs (`chat` / `complete` / `embed` / `rerank` / `classify` / `generate`). They must never depend on an engine name.

---

# 1. Executive Summary

Cognition shall provide a unified execution architecture for large language models without exposing applications to llama.cpp, GGUF, Ollama, vLLM, Transformers.js, WebLLM, ONNX Runtime, TVM, or any other particular implementation.

The application-facing abstraction is:

```text
model + task + inputs + options -> outputs
```

For language models, this becomes:

```text
model.chat(...)
model.complete(...)
model.embed(...)
model.rerank(...)
model.classify(...)
model.generate(...)
```

The initial browser runtime shall use **llama.cpp/ggml** because it provides:

* broad GGUF model compatibility;
* mature quantization support;
* CPU execution;
* GPU execution;
* an existing WebGPU backend;
* a relatively self-contained C/C++ implementation;
* a backend abstraction already separating execution devices from model semantics.

Current llama.cpp includes numerous quantization formats and CPU/GPU backends and is built on ggml. Its current browser WebGPU implementation compiles through Emscripten and Dawn's `emdawnwebgpu`; Cognition shall treat this implementation route as replaceable infrastructure rather than expose it through the public API.

Cognition shall additionally support:

```text
Cognition LLM API
        │
        ▼
Cognition Language Runtime
        │
        ▼
LLM Engine SPI
   ┌────┼──────────┬────────────┐
   │    │          │            │
 ggml  TVM        ORT       remote
   │    │          │            │
 WebGPU/WebGPU   WebGPU       vLLM
 CPU    CPU        CPU         etc.
```

Ollama shall **not** be embedded as a runtime. Cognition already owns or will own the responsibilities for which Ollama exists above its underlying engines: model acquisition, storage, lifecycle, execution selection, APIs, prompt metadata, caching, and runtime management.

vLLM shall initially be supported as a **remote/server execution target**, while Cognition adopts useful serving concepts such as prefix caching, paged KV storage, speculative decoding, continuous batching, chunked prefill, and structured generation where appropriate. Those mechanisms are core features of current vLLM.

The architectural rule is:

> **Cognition applications depend on capabilities. Engines depend on Cognition. Cognition never requires applications to depend on engines.**

---

# 2. Goals

The LLM subsystem shall provide:

1. A stable engine-independent LLM API.
2. Browser-native local inference.
3. WasmOS-hosted inference.
4. Native/server inference through the same interface.
5. CPU and WebGPU execution.
6. GGUF support through llama.cpp/ggml.
7. Compiled model execution through TVM.
8. ONNX model execution through ORT.
9. Remote execution through vLLM/OpenAI-compatible endpoints.
10. Streaming generation.
11. Tokenization.
12. embeddings.
13. chat templates.
14. structured output.
15. tool calling representation.
16. multimodal extension points.
17. deterministic model identification.
18. content-addressed model artifacts.
19. configurable execution policy.
20. model capability discovery.
21. backend capability discovery.
22. persistent model caching.
23. KV/prefix caching.
24. pipeline composition with the rest of Cognition.
25. compatibility bridges for existing ecosystems without adopting their architecture.

The design must allow:

```rust
let model = cognition::load("tg:model/qwen/qwen3-4b");

let response = model
    .chat("Explain this CQL expression.")
    .await?;
```

without the caller knowing whether execution occurred through:

```text
GGUF -> ggml -> WebGPU
GGUF -> ggml -> CPU
compiled artifact -> TVM -> WebGPU
ONNX -> ORT -> WebGPU
remote -> vLLM
```

---

# 3. Non-Goals

The first implementation does not attempt to:

* port the entire Ollama daemon to WebAssembly;
* port vLLM's Python/CUDA stack to the browser;
* expose llama.cpp APIs directly as Cognition's public API;
* establish GGUF as Cognition's universal model format;
* establish Hugging Face repository identifiers as Cognition's canonical model identifiers;
* require a particular tokenizer implementation;
* require a particular chat-template representation;
* guarantee identical floating-point output across different hardware engines;
* provide distributed multi-GPU browser inference in the initial release;
* implement LLM training.

These capabilities may be added later without changing the fundamental abstraction.

---

# 4. Architectural Principles

## 4.1 Tasks are public; engines are private

Application code expresses intent:

```text
chat
complete
embed
rerank
classify
generate
```

It does not select engine functions.

The runtime translates task semantics into engine operations.

---

## 4.2 Models are logical objects, not files

A model is not:

```text
foo.gguf
```

A Cognition model is a logical resource with:

```text
identity
architecture
capabilities
artifacts
tokenizer
prompt semantics
provenance
execution requirements
integrity hashes
optional optimized variants
```

GGUF is one possible artifact representation.

---

## 4.3 Artifacts are immutable

Every model artifact shall be content-addressed.

Conceptually:

```text
tg:model/qwen/qwen3-4b@revision
                 │
                 ▼
            model manifest
                 │
       ┌─────────┼──────────┐
       │         │          │
   GGUF Q4   TVM/WebGPU   ONNX
     hash       hash       hash
```

The logical model identifier may change resolution over time only when an unpinned alias is intentionally used.

Once resolved, execution uses immutable hashes.

---

## 4.4 Capability selection replaces framework selection

Applications shall not ask:

```text
use llama.cpp
```

unless explicitly exercising an expert override.

They shall request requirements:

```text
task: chat
local: preferred
device: gpu-preferred
max-memory: 6 GiB
structured-output: required
```

The runtime chooses the best compatible implementation.

---

## 4.5 Execution policy is separate from model semantics

These are different concerns:

```text
"What can this model do?"

versus

"Where and how should we run it?"
```

Model metadata describes capabilities.

Execution policy describes preferences and constraints.

---

## 4.6 Browser is a first-class target

Browser support is not implemented by placing an HTTP API in front of a native application.

The browser is itself an execution host:

```text
browser
  └── WasmOS/Cognition
        ├── model cache
        ├── component runtime
        ├── CPU
        ├── WebGPU
        └── local inference
```

---

# 5. Layered Architecture

The LLM subsystem is divided into six layers.

```text
┌───────────────────────────────────────┐
│  6. Application API                  │
│  chat / complete / embed / rerank    │
├───────────────────────────────────────┤
│  5. Language Semantics               │
│  templates / tools / structured data │
├───────────────────────────────────────┤
│  4. Generation Runtime               │
│  decode / sampling / KV / sessions   │
├───────────────────────────────────────┤
│  3. LLM Engine SPI                   │
│  ggml / TVM / ORT / remote           │
├───────────────────────────────────────┤
│  2. Cognition Model Runtime           │
│  artifact / tokenizer / registry     │
├───────────────────────────────────────┤
│  1. WasmOS Host Capabilities         │
│  WebGPU / threads / storage / network│
└───────────────────────────────────────┘
```

This separation is important.

For example, chat templates belong above tensor execution and should not need to be implemented independently by every backend.

---

# 6. Component Packages

Recommended WIT package organization:

```text
tegmentum:cognition-model
tegmentum:cognition-tokenizer
tegmentum:cognition-generation
tegmentum:cognition-language
tegmentum:cognition-llm-engine
tegmentum:cognition-device
tegmentum:cognition-cache
tegmentum:cognition-registry
```

Engine-specific packages:

```text
tegmentum:cognition-ggml
tegmentum:cognition-tvm
tegmentum:cognition-ort
tegmentum:cognition-remote
```

Compatibility packages:

```text
tegmentum:cognition-openai
tegmentum:cognition-ollama
```

Do not put engine names into application interfaces.

---

# 7. Core Model Interface

The existing Cognition model abstraction should be extended rather than creating an unrelated LLM model type.

Conceptual WIT:

```wit
package tegmentum:cognition-model@0.1.0;

interface types {
    enum task {
        text-generation,
        chat,
        embedding,
        reranking,
        classification,
        vision-language,
        speech-language,
    }

    record model-id {
        namespace: string,
        name: string,
        revision: option<string>,
    }

    record artifact {
        media-type: string,
        digest: string,
        size: u64,
        attributes: list<tuple<string, string>>,
    }

    record model-info {
        id: model-id,
        architecture: string,
        tasks: list<task>,
        context-length: option<u64>,
        artifacts: list<artifact>,
    }
}
```

A model resource should expose immutable metadata.

```wit
resource model {
    info: func() -> model-info;
    artifacts: func() -> list<artifact>;
}
```

The model object does **not** equal an active inference session.

That distinction matters because a model can be:

```text
resolved
downloaded
verified
cached
compiled
```

without being instantiated.

---

# 8. Model Manifest

Cognition shall define a canonical model manifest independent of GGUF, Hugging Face, Ollama, ONNX and TVM.

Illustrative representation:

```yaml
schema: tegmentum.cognition.model/v1

id:
  namespace: qwen
  name: qwen3-4b
  revision: sha256:...

architecture:
  family: qwen3
  modality:
    input: [text]
    output: [text]

capabilities:
  - chat
  - text-generation

language:
  tokenizer: qwen3-tokenizer
  chat-template: qwen3-chat-v1
  context-length: 32768

artifacts:
  - id: gguf-q4-k-m
    type: application/vnd.gguf
    digest: sha256:...
    size: 2649912345
    quantization: q4_k_m

  - id: tvm-webgpu-q4
    type: application/vnd.tegmentum.tvm-model
    digest: sha256:...
    target: webgpu

execution:
  verified:
    - engine: cognition.ggml
      version: ">=0.1"
    - engine: cognition.tvm
      version: ">=0.1"

provenance:
  source: ...
  license: ...
```

The canonical serialized representation should use the same deterministic canonicalization machinery used elsewhere in Tegmentum where practical.

JSON/YAML may be provided as presentation formats.

The canonical object should preferably be CBOR or another deterministic binary representation.

---

# 9. Artifact Resolution

Loading a model is a multi-stage operation:

```text
identifier
    │
    ▼
manifest resolution
    │
    ▼
capability validation
    │
    ▼
host capability discovery
    │
    ▼
artifact candidate filtering
    │
    ▼
engine candidate filtering
    │
    ▼
cost/ranking policy
    │
    ▼
artifact acquisition
    │
    ▼
integrity verification
    │
    ▼
engine instantiation
```

This entire process belongs in Cognition, not in individual engines.

---

# 10. Engine SPI

The most important internal API is the engine SPI.

An engine reports what it can execute.

Conceptually:

```wit
interface llm-engine {
    record engine-info {
        id: string,
        version: string,
        formats: list<string>,
        architectures: list<string>,
        devices: list<device-kind>,
        features: list<engine-feature>,
    }

    enum engine-feature {
        streaming,
        embeddings,
        structured-output,
        grammar,
        speculative-decoding,
        kv-cache,
        prefix-cache,
        multimodal,
    }

    inspect: func() -> engine-info;

    supports: func(
        model: model-description,
        requirements: execution-requirements
    ) -> support-result;

    load: func(
        artifact: artifact-source,
        options: load-options
    ) -> result<engine-model, engine-error>;
}
```

`supports()` should return more than Boolean.

Example:

```text
supported: true
score: 87
device: webgpu
estimated-memory: 3.1 GiB
features:
    structured-output: true
    speculative-decoding: false
reasons: []
```

Or:

```text
supported: false
reasons:
    - unsupported-architecture
```

This supports intelligent runtime selection and user-facing pipeline validation.

---

# 11. Engine Model and Session Separation

Once loaded:

```text
model artifact
    ↓
engine-model
    ↓
one or more inference sessions
```

An engine model owns largely immutable model state.

A session owns mutable execution state:

```text
KV cache
conversation context
sampler state
sequence positions
prefix references
statistics
```

Conceptual interface:

```wit
resource engine-model {
    create-session: func(options: session-options)
        -> result<session, engine-error>;

    memory-usage: func() -> memory-info;
}
```

This makes model sharing possible:

```text
                 engine-model
                /     |      \
               /      |       \
         session A session B session C
```

without loading model weights three times.

---

# 12. Generation Interface

Generation must be streaming from the beginning.

Do not implement:

```text
generate(prompt) -> giant completed string
```

as the primitive.

The primitive should emit generation events.

```wit
variant generation-event {
    token(token-event),
    text(text-event),
    tool-call(tool-call-event),
    usage(usage-event),
    finish(finish-reason),
    error(generation-error),
}
```

The exact Component Model async representation shall follow the async WIT/component facilities available in the targeted Wasmtime/WasmOS version.

If direct component streams are unavailable or undesirable on an initial target, expose a pull interface without changing semantics:

```wit
resource generation {
    next: func() -> result<option<generation-event>, generation-error>;
    cancel: func();
}
```

This is preferable to baking JavaScript promises or callbacks into the ABI.

---

# 13. Generation Request

A generation request shall be engine-independent.

```wit
record generation-options {
    max-output-tokens: option<u32>,
    temperature: option<f32>,
    top-p: option<f32>,
    top-k: option<u32>,
    min-p: option<f32>,
    seed: option<u64>,
    stop: list<string>,
    repetition-penalty: option<f32>,
    grammar: option<grammar>,
    response-format: option<response-format>,
}
```

Unknown options must not silently change semantics.

The runtime should distinguish:

```text
unsupported
ignored by policy
defaulted
```

---

# 14. Sampling

Sampling should be independently representable.

Initial sampler pipeline:

```text
logits
  ↓
penalties
  ↓
temperature
  ↓
top-k
  ↓
top-p
  ↓
min-p
  ↓
grammar mask
  ↓
sample
```

Engines may provide native optimized implementations.

Cognition should nevertheless define the semantic representation so applications are not coupled to llama.cpp sampler names.

A future componentized sampler interface could allow:

```text
engine logits
     ↓
sampler component
     ↓
selected token
```

This is not required for phase one if transferring full logits across the component boundary is prohibitively expensive.

---

# 15. Tokenizer Architecture

Tokenization shall be a separate Cognition capability.

```text
model
  ├── weights
  ├── tokenizer
  └── language metadata
```

Interface:

```wit
resource tokenizer {
    encode: func(text: string, options: encode-options)
        -> result<list<u32>, tokenizer-error>;

    decode: func(tokens: list<u32>, options: decode-options)
        -> result<string, tokenizer-error>;

    token-piece: func(token: u32)
        -> result<list<u8>, tokenizer-error>;

    vocabulary-size: func() -> u32;
}
```

Reasons for separating tokenization include:

* tokenizer sharing;
* testing;
* prompt-size estimation;
* pipeline composition;
* avoiding engine duplication;
* supporting models whose tokenizer implementation differs from the tensor engine.

An engine may advertise an integrated tokenizer as an optimization.

Cognition still exposes tokenizer semantics independently.

---

# 16. Chat Semantics

Chat is not an inference-engine operation.

It is:

```text
messages
   ↓
chat template
   ↓
prompt/token sequence
   ↓
generation
   ↓
message/tool results
```

Message representation:

```wit
enum role {
    system,
    developer,
    user,
    assistant,
    tool,
}

record message {
    role: role,
    content: list<content>,
}
```

Content shall be multimodal from the beginning:

```wit
variant content {
    text(string),
    image(image-ref),
    audio(audio-ref),
    document(document-ref),
    tool-result(tool-result),
}
```

A text-only implementation simply rejects unsupported modalities.

This avoids redesigning chat when vision-language models are added.

---

# 17. Chat Templates

Chat templates are model metadata.

They are not application code.

Cognition shall support:

```text
built-in template implementation
model-supplied declarative template
imported Hugging Face/Jinja-compatible template
engine-supplied fallback
```

Resolution precedence:

```text
explicit request
    >
verified Cognition model metadata
    >
artifact metadata
    >
engine fallback
```

Templates should be canonicalized into a Cognition intermediate representation where feasible rather than executing arbitrary template code.

This reduces security risk and improves portability.

---

# 18. Structured Generation

Structured output shall be first-class.

Public request:

```rust
let result: ClinicalSummary =
    model.generate_structured(prompt, schema).await?;
```

Internally:

```text
JSON Schema / grammar
        ↓
Cognition constraint representation
        ↓
engine implementation
```

Engines may implement constraints through:

```text
grammar masks
native structured generation
token filtering
xgrammar-like runtime
```

The public API should not expose those differences.

---

# 19. Tool Calling

Tool calling belongs to the language semantics layer.

Representation:

```wit
record tool {
    name: string,
    description: option<string>,
    input-schema: schema,
}
```

Generation result may produce:

```text
text
tool-call
finish
```

Cognition does not execute arbitrary tools automatically.

Tool execution is delegated to a pipeline/application/runtime policy.

This is particularly important in WasmOS because tools map naturally onto capability-secured components:

```text
LLM
 │
 ├── requests tool "terminology.lookup"
 │
 ▼
Cognition/WasmOS policy
 │
 ▼
authorized WIT component
```

That provides a much cleaner security boundary than giving the model access to arbitrary host APIs.

---

# 20. llama.cpp / ggml Backend

Initial component:

```text
cognition-ggml
```

Responsibilities:

```text
GGUF parsing
llama architecture support
ggml graph execution
quantization kernels
KV cache implementation
native llama.cpp sampling where selected
CPU backend
WebGPU backend
```

The component shall adapt llama.cpp to the Cognition engine SPI.

It shall not export llama.cpp's C API to application components.

Current ggml explicitly defines a backend interface for devices, buffers and computation, making this adaptation structurally aligned with upstream rather than requiring Cognition to treat llama.cpp as one monolithic executable.

---

# 21. Browser ggml Execution

Phase-one execution:

```text
Browser
  │
  ├── Cognition component
  │
  ├── cognition-ggml
  │     └── llama.cpp
  │            └── ggml
  │                  ├── WebGPU
  │                  └── CPU
  │
  └── browser host adapter
        ├── WebGPU
        ├── storage
        └── networking
```

The initial port may use upstream's Emscripten WebGPU path to achieve functionality.

That dependency is considered transitional.

Desired end state:

```text
ggml
 ↓
Cognition/WasmOS WebGPU abstraction
 ↓
browser WebGPU
```

rather than:

```text
ggml
 ↓
Emscripten compatibility environment
 ↓
emdawnwebgpu
 ↓
browser
```

The replacement should occur only after the initial backend is working and benchmarked.

Do not make removal of Emscripten a phase-one blocker.

---

# 22. CPU Backend

CPU execution is mandatory.

It provides:

* browsers without usable WebGPU;
* test infrastructure;
* deterministic fallback;
* small models;
* server environments;
* failure recovery.

The runtime should detect:

```text
threads
SIMD
memory limits
hardware concurrency
```

and expose them through host/device capabilities.

Browser multithreading may require appropriate SharedArrayBuffer/cross-origin isolation constraints. The host adapter is responsible for reporting availability accurately rather than allowing the engine to assume pthreads exist.

---

# 23. TVM LLM Backend

Cognition already has a TVM runtime.

The second major LLM backend should therefore be:

```text
cognition-tvm
```

This backend is particularly valuable for precompiled, target-optimized models.

Execution path:

```text
logical Cognition model
       ↓
compiled TVM artifact
       ↓
Cognition TVM runtime
       ↓
WebGPU
```

The runtime selector should prefer a validated optimized TVM artifact over generic GGUF when benchmarks establish that it is superior for the current host.

Example scoring:

```text
TVM WebGPU optimized artifact    100
ggml WebGPU                       80
ORT WebGPU                        65
ggml CPU                          30
remote service                    policy dependent
```

These numbers are illustrative and should not be hard-coded globally.

---

# 24. ORT Backend

The existing Cognition ORT runtime should support language models when a compatible ONNX representation exists.

```text
ONNX artifact
    ↓
Cognition ORT
    ↓
CPU/WebGPU
```

ORT should not receive special LLM-specific application APIs.

Instead:

```text
Cognition language runtime
        ↓
LLM engine abstraction
        ↓
ORT implementation
```

This means a caller uses exactly the same:

```text
chat()
generate()
embed()
```

surface.

---

# 25. Remote Backend

A remote engine enables Cognition to run the same model API against server infrastructure.

```text
Cognition
   ↓
remote engine
   ↓
protocol adapter
   ├── OpenAI
   ├── vLLM
   └── Cognition native
```

This allows:

```text
browser local inference
```

and:

```text
H100 server inference
```

to share application code.

---

# 26. vLLM Integration

vLLM should initially be treated as a serving target, not a browser library.

Current vLLM is heavily optimized around server workloads including PagedAttention, continuous batching, chunked prefill, prefix caching, speculative decoding and extensive parallel execution.

Adapter:

```text
cognition-remote-vllm
```

Responsibilities:

```text
model mapping
request conversion
stream conversion
structured output mapping
tool-call mapping
usage accounting
error normalization
```

Application code remains:

```rust
model.chat(...)
```

regardless of whether execution occurs locally or through vLLM.

---

# 27. Concepts to Adopt from vLLM

Cognition should independently implement useful mechanisms where browser/local workloads benefit.

Candidates include:

### Prefix caching

Reuse prompt computation for common prefixes.

Especially valuable for:

```text
system prompt
+ large document
+ repeated user queries
```

### Paged KV management

Do not require every conversation to reserve a maximum-sized contiguous KV cache.

### Chunked prefill

Break large prompt prefill into schedulable units.

### Speculative decoding

Support:

```text
draft model
    ↓
candidate tokens
    ↓
target verification
```

### Continuous batching

Primarily relevant to WasmOS servers or applications running multiple concurrent generation requests.

Do not make it an initial browser requirement.

---

# 28. Ollama Compatibility

Cognition shall not depend on Ollama.

Optional compatibility is nevertheless useful.

Two compatibility directions are possible.

## Import

Allow:

```text
ollama://model
```

or Ollama metadata to be translated into a Cognition model manifest.

## API compatibility

Optionally expose an Ollama-compatible HTTP endpoint:

```text
/api/generate
/api/chat
/api/embed
```

implemented by Cognition.

Architecture:

```text
Ollama-compatible client
          ↓
Cognition Ollama adapter
          ↓
Cognition API
          ↓
selected engine
```

not:

```text
Cognition
 ↓
Ollama daemon
 ↓
llama.cpp
```

---

# 29. Device Abstraction

Execution engines should query a common Cognition device model.

```wit
enum device-kind {
    cpu,
    gpu,
    npu,
    remote,
}

record device {
    id: string,
    kind: device-kind,
    backend: string,
    memory: option<u64>,
    features: list<string>,
}
```

Browser example:

```text
cpu:
    SIMD: yes
    threads: yes
    cores: 12

gpu:
    api: WebGPU
    limits: ...
    adapter: ...
```

Never use browser user-agent strings as the primary capability mechanism.

Perform capability detection.

---

# 30. WebGPU Host Boundary

WebGPU should eventually be a WasmOS host capability.

The desired architectural relationship is:

```text
component
   ↓ WIT/capability
WasmOS
   ↓
WebGPU host implementation
   ↓
navigator.gpu
```

This enables multiple components to share a consistent GPU capability model rather than individually importing JavaScript-specific bindings.

The llama.cpp Emscripten bridge may temporarily bypass this ideal boundary during initial integration.

---

# 31. Memory Architecture

LLM workloads make memory management part of the public runtime architecture.

Memory classes:

```text
model weights
compiled kernels
tokenizer
KV cache
temporary compute buffers
GPU buffers
output buffers
artifact cache
```

Cognition should track these separately.

Example introspection:

```text
model weights       2.45 GiB
GPU buffers         2.31 GiB
KV cache             512 MiB
temporary            187 MiB
tokenizer              8 MiB
```

This is significantly more useful than an eventual WebAssembly out-of-memory error.

---

# 32. Model Loading Strategy

Avoid copying multi-gigabyte model data repeatedly.

Desired flow:

```text
network/cache
     ↓
immutable artifact storage
     ↓
stream/read-only view
     ↓
engine
```

Where possible:

* map or stream model ranges;
* avoid constructing duplicate JavaScript `ArrayBuffer`s;
* avoid copying entire artifacts into component linear memory;
* maintain GPU-resident weights where possible;
* lazy-load tensors when supported.

The exact zero-copy mechanics will vary by browser and Wasm host capability.

The architectural requirement is to expose ranged artifact access rather than requiring engines to receive `list<u8>` containing entire model files.

---

# 33. Artifact Source Interface

Use an object/capability:

```wit
resource artifact-source {
    size: func() -> u64;

    read: func(
        offset: u64,
        length: u64
    ) -> result<list<u8>, io-error>;
}
```

Potential future extension:

```text
map-region
GPU-direct staging
shared immutable buffers
stream ranges
```

This avoids making model size an ABI problem.

---

# 34. Persistent Browser Cache

Cognition's existing model distribution/cache architecture should own browser model persistence.

Layers:

```text
logical model manifest
       ↓
content hashes
       ↓
local immutable artifact cache
       ↓
optional WasmOS swarm/Xet source
       ↓
origin/Hugging Face fallback
```

The LLM runtime only asks for an artifact by digest.

It does not decide how it is downloaded.

---

# 35. Cache Eviction

Because LLM artifacts are large, eviction must be model-aware.

State should distinguish:

```text
manifest cached
artifact complete
artifact partial
artifact pinned
artifact active
artifact evictable
artifact swarm-contributing
```

The existing Cognition distributed shard/cache design can preserve selected shards after logical eviction.

The inference layer must merely pin artifacts while they are actively required.

---

# 36. Session and KV Cache

Session API:

```wit
resource session {
    generate: func(request: generation-request)
        -> result<generation, generation-error>;

    reset: func();

    stats: func() -> session-stats;
}
```

Future:

```text
snapshot()
restore()
fork()
```

`fork()` is particularly useful:

```text
common prefix
      ↓
    session
     /   \
    /     \
question A question B
```

without recomputing the common prefix.

---

# 37. KV Cache Keying

Reusable prefix cache entries should be tied to:

```text
model digest
tokenizer digest
engine semantic version
execution precision
token sequence
relevant model options
```

Never reuse a cache solely because prompt strings match.

Tokenizer or model differences invalidate it.

---

# 38. Runtime Selection Policy

Runtime selection should be a generic constraint/ranking operation.

Input:

```text
model
task
host capabilities
available artifacts
available engines
user policy
memory budget
performance history
```

Output:

```text
execution plan
```

Example:

```text
Request:
    qwen3-4b
    chat
    local preferred
    GPU preferred
    max memory 5 GiB

Candidates:

1 TVM/WebGPU
    compatible: yes
    memory: 3.0 GiB
    benchmark score: 94

2 ggml/WebGPU
    compatible: yes
    memory: 3.2 GiB
    benchmark score: 83

3 ggml/CPU
    compatible: yes
    memory: 2.8 GiB
    benchmark score: 29

4 remote/vLLM
    compatible: yes
    local policy penalty

Selected:
    TVM/WebGPU
```

---

# 39. Execution Overrides

Expert users shall be able to override the planner.

Example:

```rust
model.with_execution(
    ExecutionPolicy::new()
        .require_engine("cognition.ggml")
        .require_device(Device::Cpu)
)
```

Overrides should be explicit constraints.

Normal application code should not require them.

---

# 40. Performance Database

Cognition should maintain optional local performance observations.

Key:

```text
engine
engine version
model artifact
device fingerprint
browser/runtime version
configuration
```

Measurements:

```text
load time
prefill tokens/sec
decode tokens/sec
peak memory
GPU memory
first-token latency
```

The planner can eventually use empirical measurements rather than static assumptions.

---

# 41. Telemetry

Local runtime statistics:

```wit
record generation-stats {
    input-tokens: u64,
    output-tokens: u64,
    load-duration-ns: option<u64>,
    prefill-duration-ns: u64,
    decode-duration-ns: u64,
    first-token-duration-ns: u64,
    peak-memory: option<u64>,
}
```

Expose derived metrics:

```text
prefill tokens/sec
decode tokens/sec
time to first token
```

Do not require remote telemetry collection.

Telemetry export is a separate policy decision.

---

# 42. Pipeline Integration

LLMs shall participate in the generic Cognition component pipeline.

Example:

```text
PDF
 ↓
MuPDF
 ↓
page image
 ↓
OCR
 ↓
text
 ↓
LLM
 ↓
structured extraction
 ↓
DuckDB
```

Or:

```text
DICOM image
 ↓
vision model
 ↓
findings
 ↓
LLM
 ↓
FHIR DiagnosticReport
```

The pipeline system reasons about types and capabilities, not framework names.

Example node:

```text
Input:
    text

Capability:
    structured-generation

Output:
    ClinicalFinding
```

The graph planner determines that an appropriate LLM model can satisfy it.

---

# 43. MediaPipe-Like Integration

The LLM design should plug directly into the Cognition pipeline framework being developed separately.

Graph:

```text
[input:text]
      │
      ▼
[language:chat]
      │
      ▼
[output:text]
```

A more complex graph:

```text
[input:image]
      │
      ▼
[vision:ocr]
      │ text
      ▼
[language:structured-generate]
      │ JSON
      ▼
[validation:schema]
```

The graph editor can reject invalid connections using WIT/type metadata before runtime.

---

# 44. JavaScript API

JavaScript should expose ergonomic wrappers rather than become the implementation layer.

```javascript
const model = await cognition.load("tg:model/qwen/qwen3-4b");

for await (const event of model.chat({
  messages: [
    { role: "user", content: "Explain CQL." }
  ]
})) {
  if (event.type === "text") {
    output.append(event.text);
  }
}
```

The JavaScript package should largely be generated/adapted from the component interface.

Avoid reproducing Transformers.js-style framework logic in JavaScript.

---

# 45. Rust API

Desired Rust facade:

```rust
let model = cognition
    .model("tg:model/qwen/qwen3-4b")
    .load()
    .await?;

let mut generation = model
    .chat()
    .user("Explain CQL.")
    .generate()
    .await?;

while let Some(event) = generation.next().await? {
    match event {
        Event::Text(text) => print!("{text}"),
        Event::Finished(_) => break,
        _ => {}
    }
}
```

For simple cases:

```rust
let answer = model.chat("Explain CQL.").await?;
```

Both map onto the same component API.

---

# 46. OpenAI-Compatible API

Cognition should optionally provide an OpenAI-compatible service adapter.

```text
POST /v1/chat/completions
POST /v1/completions
POST /v1/embeddings
```

Architecture:

```text
OpenAI-compatible HTTP
         ↓
protocol adapter
         ↓
Cognition language API
         ↓
runtime planner
         ↓
selected engine
```

This provides immediate compatibility with existing applications without making the OpenAI protocol Cognition's internal architecture.

---

# 47. Security

Model files are untrusted inputs.

Requirements:

* bounds-check all artifact parsing;
* cap model-declared tensor sizes;
* validate offsets and dimensions;
* enforce configurable memory budgets;
* sandbox imported native code;
* never execute model-packaged native code implicitly;
* validate chat-template representations;
* disallow arbitrary Jinja/Python/JavaScript execution by default;
* integrity-check artifacts;
* treat remote model metadata as untrusted;
* place networking behind WasmOS capabilities;
* place filesystem/storage behind WasmOS capabilities.

One of Cognition's advantages is that arbitrary custom model logic does not need to become arbitrary native host execution.

Custom model behavior can itself be a sandboxed component.

---

# 48. Custom Model Components

Where a model requires behavior not available in existing engines:

```text
model manifest
    │
    ├── weights
    └── custom Cognition component
```

The custom component executes with explicit capabilities.

This is preferable to formats that embed arbitrary host-native extensions into model loading.

---

# 49. Resource Limits

Every execution session should support budgets:

```text
maximum model memory
maximum KV memory
maximum context tokens
maximum output tokens
maximum wall time
maximum CPU
optional GPU budget
```

WasmOS resource control should enforce what can be enforced at the host level.

---

# 50. Cancellation

Generation must be cancellable.

```text
user clicks Stop
      ↓
generation.cancel()
      ↓
Cognition runtime
      ↓
engine cancellation
      ↓
kernel reaches cancellation boundary
```

Engines should check cancellation between suitable decode/dispatch operations.

A stopped generation should not require destruction and reloading of the model.

---

# 51. Error Model

Normalize engine-specific failures.

Categories:

```text
model-not-found
artifact-not-found
integrity-failure
unsupported-model
unsupported-task
unsupported-device
insufficient-memory
context-overflow
invalid-input
invalid-template
engine-failure
device-lost
network-failure
cancelled
resource-limit
```

Preserve engine diagnostic detail as optional structured metadata.

Application logic should not parse llama.cpp strings.

---

# 52. Recovery

The planner should optionally retry safe failures.

Example:

```text
TVM/WebGPU
     ↓
device allocation failed
     ↓
ggml/WebGPU
     ↓
device lost
     ↓
ggml/CPU
```

Fallback is controlled by policy.

A user requiring local GPU execution can disable fallback.

---

# 53. Model Validation

Cognition should distinguish:

```text
known
compatible
tested
verified
```

A model artifact may be syntactically acceptable without being known-good.

Recommended manifest status:

```text
cognition.ggml:
    compatible: true
    verified:
      chrome-webgpu: pass
      wasmos-cpu: pass

cognition.tvm:
    compatible: true
    verified:
      chrome-webgpu: pass
```

This integrates naturally with the larger Cognition goal of distributing models that have actually been tested.

---

# 54. Engine Conformance Suite

Every LLM engine implementation must pass a common test suite.

Tests should include:

### Model lifecycle

```text
load
unload
multiple sessions
repeated load
cancellation
```

### Tokenization

```text
encode
decode
special tokens
Unicode
round trips
```

### Generation

```text
greedy deterministic generation
seeded sampling
stop sequence
max token termination
context overflow
```

### Streaming

```text
event ordering
cancellation
UTF-8 chunk boundaries
finish reasons
```

### Structured output

```text
valid schema
unsatisfiable schema
nested schema
```

### Error behavior

```text
invalid artifact
unsupported model
OOM
device loss
```

---

# 55. Golden Tests

For deterministic configurations use golden outputs:

```text
model digest
prompt tokens
sampler configuration
expected token IDs
```

Compare token IDs rather than rendered strings where appropriate.

Cross-engine numeric differences may require a distinction between:

```text
exact conformance
semantic conformance
```

---

# 56. Performance Benchmarks

Every backend shall report at least:

```text
model load time
time to first token
prefill tokens/sec
decode tokens/sec
peak host memory
peak GPU memory where measurable
artifact transfer volume
```

Reference model classes:

```text
~0.5B
~1.5B
~3B
~7B
```

Reference quantizations:

```text
Q4
Q8
FP16 where practical
```

Reference browsers:

```text
Chrome/Chromium
Firefox when WebGPU target is suitable
Safari when WebGPU target is suitable
```

CPU fallback must also be benchmarked.

---

# 57. Repository Layout

Recommended:

```text
cognition/
  crates/
    cognition-model/
    cognition-language/
    cognition-tokenizer/
    cognition-generation/
    cognition-engine/
    cognition-planner/
    cognition-cache/

  components/
    cognition-ggml/
    cognition-tvm/
    cognition-ort/
    cognition-remote/

  adapters/
    openai/
    ollama/
    vllm/

  wit/
    model/
    tokenizer/
    language/
    generation/
    engine/
    device/

  tests/
    conformance/
    models/
    browser/
    performance/

  examples/
    browser-chat/
    browser-structured-output/
    browser-embedding/
    openai-server/
```

If engines already live in separate repositories, retain that arrangement and place only shared contracts/tests in Cognition.

---

# 58. Implementation Phases

## Phase 0 — Contracts

Implement:

* model manifest;
* model resource;
* engine SPI;
* session resource;
* tokenizer interface;
* generation request/events;
* device description;
* error model.

Deliverable:

```text
WIT packages compile
Rust bindings compile
mock LLM engine passes conformance tests
```

This phase is deliberately engine-independent.

---

## Phase 1 — llama.cpp CPU

Componentize llama.cpp/ggml with CPU execution.

Implement:

```text
GGUF load
tokenization
session creation
greedy generation
sampling
streaming
cancellation
stats
```

Target:

```text
WasmOS native host
browser Wasm CPU
```

Deliverable:

```rust
cognition.load(...).chat(...)
```

works without WebGPU.

---

## Phase 2 — llama.cpp WebGPU

Enable existing ggml WebGPU implementation.

Initially permit upstream Emscripten/Dawn integration.

Deliverables:

```text
GPU detection
model GPU loading
prefill
decode
device loss handling
CPU fallback
benchmarks
```

Compare:

```text
ggml CPU
ggml WebGPU
```

for representative models.

---

## Phase 3 — Cognition model registry integration

Integrate:

```text
logical identifiers
content-addressed artifacts
persistent browser cache
model verification metadata
stream/range artifact access
```

At this point applications should no longer need explicit URLs to GGUF files.

---

## Phase 4 — Language semantics

Add:

```text
chat messages
chat templates
structured generation
tool definitions
embeddings
```

Move any duplicated engine-level prompt processing into common Cognition code.

---

## Phase 5 — TVM LLM backend

Add TVM execution behind the same SPI.

Compile selected reference models for WebGPU.

Compare:

```text
TVM/WebGPU
versus
ggml/WebGPU
```

Planner begins dynamic backend selection.

---

## Phase 6 — ORT LLM backend

Expose compatible ONNX language models through the same engine SPI.

No new application API.

---

## Phase 7 — Remote/vLLM

Implement remote engine.

Support:

```text
vLLM/OpenAI-compatible generation
streaming
embeddings
structured output where available
tool calls
```

---

## Phase 8 — Compatibility services

Implement optional:

```text
OpenAI-compatible server
Ollama-compatible server
```

Both are façades over Cognition.

---

## Phase 9 — Advanced inference

Investigate:

```text
prefix caching
session fork
paged KV allocation
speculative decoding
chunked prefill
multi-request batching
LoRA adapters
```

Prioritize based on measured browser workloads.

---

## Phase 10 — Remove unnecessary Emscripten boundary

Once the WebGPU backend is stable and performance baselines exist, investigate direct integration between ggml and the WasmOS WebGPU host capability.

Success criteria:

```text
same or better correctness
same or better performance
smaller deployment
simpler host integration
no JavaScript glue requirement
```

Only then retire the transitional path.

---

# 59. MVP Acceptance Criteria

The first useful browser release is complete when this works:

```javascript
const model =
  await cognition.load("tg:model/qwen/qwen3-1.7b");

const stream = await model.chat({
  messages: [
    { role: "user", content: "What is WebAssembly?" }
  ]
});

for await (const event of stream) {
  console.log(event);
}
```

with:

* immutable model identification;
* persistent model cache;
* GGUF artifact;
* llama.cpp/ggml backend;
* WebGPU when available;
* CPU fallback;
* streaming generation;
* cancellation;
* tokenizer support;
* basic chat template;
* memory accounting;
* execution statistics;
* no application dependency on llama.cpp;
* no application dependency on Ollama;
* no Python;
* no server requirement.

---

# 60. Architectural Decisions

The following should be considered settled unless implementation evidence requires revisiting them.

**AD-1: Cognition owns the public LLM abstraction.**

No external LLM framework defines the Cognition API.

**AD-2: llama.cpp/ggml is the initial general-purpose LLM engine.**

It is an implementation, not the abstraction.

**AD-3: GGUF is an artifact format, not the Cognition model format.**

A Cognition model may have GGUF, ONNX, TVM or future artifacts.

**AD-4: Ollama is compatibility surface, not runtime infrastructure.**

Cognition implements equivalent responsibilities itself.

**AD-5: vLLM is initially a remote/server backend.**

Useful algorithms may be adopted independently.

**AD-6: TVM is the primary candidate for optimized compiled WebGPU models.**

This leverages the existing Cognition runtime.

**AD-7: ORT remains a peer inference backend.**

No special LLM application surface is required.

**AD-8: Chat is above inference.**

Messages/templates/tools are not ggml operations.

**AD-9: Tokenization is independently modeled.**

Engine integration may optimize it without owning its semantics.

**AD-10: Streaming is primitive.**

Completed strings are convenience APIs.

**AD-11: Models and sessions are separate resources.**

Weights should be shareable across sessions.

**AD-12: Device selection is policy-driven.**

Applications specify requirements, not hardware plumbing.

**AD-13: Browser execution is a first-class target.**

Remote inference is optional, not assumed.

**AD-14: Emscripten is permitted as bootstrap infrastructure but is not part of the permanent API contract.**

**AD-15: Model distribution and inference are separate subsystems.**

Engines consume immutable artifact capabilities; they do not implement download managers.

---

# 61. Longer-Term Architecture

The eventual system should look like this:

```text
                       Application
                           │
                    Cognition task API
                           │
              ┌────────────┼────────────┐
              │            │            │
            Chat         Vision       Speech
              │            │            │
              └────────────┼────────────┘
                           │
                    Pipeline planner
                           │
                    Model resolver
                           │
                    Execution planner
                           │
      ┌────────────────────┼────────────────────┐
      │                    │                    │
    local                local                remote
   generic             optimized
      │                    │                    │
   ggml                  TVM/ORT              vLLM
      │                    │                    │
 ┌────┴────┐          ┌────┴────┐              │
 │         │          │         │              │
CPU     WebGPU       CPU     WebGPU           GPU
```

The important property is what does **not** appear above the engine boundary:

```text
GGUF
llama.cpp
Ollama
vLLM
ONNX
TVM
Hugging Face
WebLLM
Transformers.js
```

Those are implementation and distribution concerns.

To the application, there is simply:

```text
Cognition
```

---

# 62. Strategic Outcome

The existing LLM ecosystem repeatedly conflates several distinct concerns:

```text
model storage
model formats
tokenization
inference
GPU kernels
generation
chat templates
model management
serving
HTTP APIs
application semantics
```

Different projects bundle different subsets of those responsibilities, which is why llama.cpp, Ollama, vLLM, WebLLM and Transformers.js appear to overlap while actually operating at different architectural layers.

Cognition should explicitly separate those concerns and reconnect them through typed component interfaces.

That produces a system in which:

```text
llama.cpp becomes an engine
GGUF becomes an artifact
Ollama becomes a compatibility API
vLLM becomes a remote execution target
TVM becomes an optimized engine
ORT becomes an alternate engine
Hugging Face becomes an artifact source
WebGPU becomes a device capability
```

while the user sees:

```rust
let model = cognition::load("tg:model/qwen/qwen3-4b");

let result = model.chat("Hello").await?;
```

That is the intended Cognition abstraction.
