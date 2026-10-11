# Tegmentum Cognition OpenVINO Backend

> **§0 Reading guide.** The body of this document (§1 onward) is the
> verbatim design commitment for the OpenVINO integration. §0 is a
> compressed status snapshot to help future work land against the
> right layer: what is already built, what is queued, and in what
> order. If §0 and the body ever disagree, the body wins — update
> §0 to match.

---

## §0.1 Sister specs

This spec sits alongside the layered Cognition architecture:

```text
  OpenVINO Backend              (THIS SPEC — 74 sections)
        │  engine implementation, plugs into
        ▼
  LLM Runtime Architecture      (docs/spec/cognition-llm-runtime.md)
        │  specialization of language models on top of
        ▼
  Semantic-Model Framework      (docs/spec/cognition-semantic-model-framework.md)
        │  AI-specific packaging, HF import, .cog, facades
        ▼
  Component-Pipeline Framework  (docs/spec/cognition-component-pipeline-framework.md)
        │  generic typed component graphs, MediaPipe-equivalent
        ▼
  TRI Architecture              (docs/spec/cognition-tri.md)
        │  identity, resolver, lockfile, distribution
        ▼
  WasmOS host capabilities      (WebGPU, threads, storage, network)
```

OpenVINO is an **engine** in the cognition-engine-adapters shape —
it sits at the same layer as ORT, TVM, ExecuTorch, LiteRT. The
public Cognition API stays model- and task-oriented; OpenVINO is
selectable by the planner (or explicitly by name for debugging)
but never leaks its own API upward.

## §0.2 Status snapshot

**Phase 0 complete (2026-09-04).** `cognition-openvino-adapter`
scaffold + load/compile path shipped against Homebrew's OpenVINO
2026.3.1; two `--ignored`-gated integration smoke tests pass under
`--features real-runtime`. Bindgen host-target mismatch on Apple
Silicon unblocked (mirrors the inflect-tvm-kernel fix). Scalar
rank-0 tensor path (spike §3.1 finding) also closed same day —
hand-crafted `ov_shape_t` bypasses the missing C-API scalar
constructor. See `docs/spec/OPENVINO-UPSTREAM-SPIKE.md` §§2-4 +
§5 verdict.

**Phase 1 engine conformance PASSES (2026-09-04).** The full
`cognition_runtime::Engine` trait-invariant suite runs against
`OpenVinoEngine` under `--features real-runtime` — 11/11 tests
(4 stub + 7 real-runtime): object safety, runtime-string
discipline, load rejection of empty artifact + unknown device,
load succeeds on valid ONNX, metadata round-trip, partial-input
typed-error surface, repeated load, independent LoadedModel
handles. See `crates/cognition-openvino-adapter/tests/conformance.rs`.
Phase 1's §50 "conformance test pass" exit criterion is satisfied
for the engine SPI layer.

**Phase 1 non-blockers closed 2026-09-04:**

- **Cross-engine argmax parity vs ORT (§53).** PASS. MobileNetV2
  through both engines produces argmax=111 on the same input.
  Test at `crates/cognition-cross-engine-tests/tests/ort_vs_openvino_mobilenet_argmax.rs`.
- **Warm-inference + compile timing.** MEASURED. compile_model
  ~273 ms, cold infer ~7 ms, warm p50 ~3.4 ms for MobileNetV2
  on Apple Silicon CPU. Test at
  `crates/cognition-openvino-adapter/tests/warm_inference_bench.rs`.

**Phase 2N registration in wasi-nn-native-host (2026-09-04).**
`cognition_openvino_adapter_host::add_openvino_runtime_to_linker`
plugged into `add_all_wasi_nn_primitives`; OpenVINO joins the
five-engine trilateral+ matrix alongside ORT / TVM / LiteRT /
ExecuTorch.

**Device-enumeration prerequisite for Phases 5–8 (2026-09-04).**
`OpenVinoEngine::list_available_devices()` wraps
`ov_core_get_available_devices` so the planner (Phase 7) + GPU /
NPU discovery slices (Phases 5–6) + AUTO / HETERO dispatch
(Phase 8) can query concrete devices. Every advertised device
loads cleanly (conformance suite exercises this). Meta-devices
(`AUTO` / `HETERO:GPU,CPU` / `MULTI:*`) stay opaque
pass-through via `with_device`.

**Phase 4 Native CPU hardening (2026-09-04).** Five knobs
wire through `ov_core_set_property` before compile:

| Knob | Property | Spec |
|---|---|---|
| `with_performance_hint(...)` | `PERFORMANCE_HINT` | §14 |
| `with_hint_num_requests(...)` | `PERFORMANCE_HINT_NUM_REQUESTS` | §15 |
| `with_num_streams(...)` | `NUM_STREAMS` | Phase 4 threads |
| `with_inference_num_threads(...)` | `INFERENCE_NUM_THREADS` | Phase 4 threads |
| `with_cache_dir(...)` | `CACHE_DIR` | §21 |

`PerformanceHint::{Latency, Throughput, CumulativeThroughput}`
maps to the corresponding OpenVINO mode. `HardeningConfig`
snapshot accessor for logging + tests.

Cache demonstrates ~9× speedup on repeat compile of an
identical model (Apple Silicon CPU, MobileNetV2):
`cold_ms=2298.04, warm_ms=259.08`. Full test suite: 6 stub
+ 13 real-runtime pass. See
`crates/cognition-openvino-adapter/tests/conformance.rs`.

**Phases 5 / 6 / 8 core surface (2026-09-04).**
- Phase 5: `OpenVinoEngine::gpu_devices()` + `has_gpu()`
  filter `list_available_devices` by name prefix.
- Phase 6: `npu_devices()` + `has_npu()` mirror shape.
- Phase 8: `MetaDevice::{Auto, Hetero, Multi}` enum +
  `with_meta_device(...)` builder render the correct
  `AUTO` / `HETERO:GPU,CPU` / `MULTI:GPU,CPU` device string.
  `MetaDevice::auto_any()` for the empty-list `AUTO` case.

Phase 8 verified end-to-end on this Mac: `AUTO` and `AUTO:CPU`
both compile successfully (only CPU present, AUTO gracefully
picks it). Phase 5/6 GPU/NPU return empty lists here (no
Intel plugin on Apple Silicon) — the invariant tested is
that the discovery calls return cleanly + `has_gpu()` /
`has_npu()` mirror emptiness. Full test suite: 17 stub +
17 real-runtime pass. See
`crates/cognition-openvino-adapter/tests/conformance.rs`.

Phases 5–6 execution paths are hardware-blocked (need Intel
GPU / Core Ultra NPU); Phase 7 (Planner Integration) is the
next non-hardware-blocked slice.

Sibling engine adapters that this integration will mirror:

| Engine | Adapter crate | Runtime satisfier | Status |
|---|---|---|---|
| ORT | `crates/cognition-ort-adapter` | `crates/wasmos-host-primitives-w48` (onnx) | Shipped end-to-end |
| TVM | `crates/cognition-tvm-adapter` | `crates/inference-provider-tvm` | Shipped |
| ExecuTorch | `crates/cognition-executorch-adapter` | `crates/inference-provider-executorch` | Shipped |
| LiteRT | `crates/cognition-litert-adapter` | `crates/inference-provider-litert` | Shipped |
| **OpenVINO** | `crates/cognition-openvino-adapter` | `host:openvino-runtime@0.1.0` WIT (Phase 2N slice 1) | **Phase 0 + Phase 1 complete** |

The adapter shape to follow is `cognition-ort-adapter`: implements
`cognition_runtime::Engine` from `xet-wasm/crates/cognition-runtime`,
registered via `Registry::register(RuntimeRequirement::openvino(),
Arc::new(OpenVinoEngine::new()))`.

## §0.3 Priority-ordered queue

Phases below track §65 of the body. Do not reorder without updating
the body.

1. **Phase 0 — Upstream Validation** (§65.0, **amended
   2026-09-01**). Deliverable: this spec +
   `OPENVINO-UPSTREAM-SPIKE.md` covering pinned OpenVINO version
   (latest 2026.x release tag per amendment), native build recipe,
   binary sizes, dependency inventory, patch list, **plus** a
   research subsection answering "can OpenVINO's C++ core build
   under wasi-sdk without Emscripten" (see amended §23). Exit:
   one native inference of a small ONNX model succeeds AND the
   wasi-sdk build feasibility question has a Yes/No/How-Much
   answer with evidence. Browser inference success is deferred
   into Phase 2 since the artifact producing it no longer exists
   in Phase 0.
2. **Phase 1 — Minimal Engine Adapter** (§65.1). CPU only, ONNX
   + IR where practical. Deliverable: `cognition-openvino-adapter`
   crate passing the cognition-engine conformance suite (§50).
3. **Phase 2 splits (per Phase-0 verdict landed 2026-09-01,
   see `docs/spec/OPENVINO-UPSTREAM-SPIKE.md §5`):**
   - **Phase 2N — Native Component Boundary.** Wrap the native
     OpenVINO runtime behind a wasmtime component boundary
     (Layer-1 primitive + wit-bindgen adapter) for native
     Cognition hosts.  Slice 1 landed 2026-09-02:
     `host:openvino-runtime@0.1.0` WIT at
     `wit-packages/host-openvino-runtime/` mirrors the shape of
     the ORT / TVM / LiteRT / ExecuTorch siblings.  Slice 2 is
     the native satisfier (Rust `wasmtime::component::Linker`
     wiring around `cognition-openvino-adapter`).  Slice 3 is
     the wasm provider component
     (`crates/inference-provider-openvino/`) that imports the
     Layer-1 WIT and exports `tegmentum:ai/inference`, matching
     the `inference-provider-ort` pattern.  Lands alongside
     Phase 4.
   - **Phase 2B — Browser Componentization (DEFERRED).** The
     wasi-sdk feasibility verdict is **No-blocked (hard)** —
     OpenVINO 2026.x CPU plugin requires AVX2 (256-bit x86 JIT
     via xbyak) and the CMake build system has zero first-class
     Wasm support. Effort estimate: **months, 3–6× llama.cpp
     Path D**. Options are (a) frontend/transformer subset only
     (no execution), (b) a scalar reference CPU plugin ported
     from historical MKLDNNPlugin, or (c) re-target the ARM
     Compute Library JIT emitters to wasm-simd128. This becomes
     a distinct followup research arc, gated on answers to the
     three unknowns in OPENVINO-UPSTREAM-SPIKE.md §5.
4. **Phase 3 — Browser Optimization** (§65.3). Was going to sit
   on top of Phase 2's browser artifact; **rescheduled** since
   Phase 2B is deferred. When Phase 2B lands, Phase 3 folds in
   naturally (strip unused, SIMD, size reduction, lazy load).
   Non-negotiable per §23 amendment holds regardless: no
   Emscripten runtime deps in the shipped Cognition graph.
5. **Phase 4 — Native CPU** (§65.4). Production packaging, thread
   controls, compilation cache (§21–§22), request pooling (§15).
6. **Phase 5 — GPU** (§65.5). Intel GPU discovery + execution;
   multi-GPU IDs (§29); fallback.
7. **Phase 6 — NPU** (§65.6). Intel NPU on Core Ultra; hardware
   CI; power/performance measurements.
8. **Phase 7 — Planner Integration** (§65.7). OpenVINO participates
   in scoring (§30–§32), failure memory (§37), cache-aware
   selection (§21).
9. **Phase 8 — Advanced OpenVINO Features** (§65.8). AUTO / HETERO
   / batching / async pools / GenAI internals / ExecuTorch-OpenVINO
   composition (§12–§13, §34–§35). Optimizations, not prerequisites.

Cross-cutting deliverables that overlap multiple phases:

- **Model manifest engine advertisement** (§10) — one-line change
  in the semantic-model framework once Phase 1 lands.
- **Cross-engine correctness suite** (§53) — new tests that live
  in a shared location so ORT / TVM / OpenVINO reuse the same
  reference outputs. Land alongside Phase 1.
- **CLI diagnostics** (`cognition engines`, `cognition engine
  openvino`, `cognition explain`) (§63–§64) — small, ship
  whenever convenient after Phase 4.

## §0.4 Cross-reference (shipped vs queued)

| Section | Status | Where / notes |
|---|---|---|
| §1–§4 Executive summary / goals / non-goals / principle | Narrative | Drives the queue in §0.3 |
| §5 Repository layout | Design | Adapter lives at `crates/cognition-openvino-adapter` (not `engines/`) — matches sibling naming |
| §6 Runtime variants (Wasm / native) | **Native LIVE; Wasm deferred** | Phase 2N shipped through slice 3 (`inference-provider-openvino` @ 297d6a1); native OpenVINO engine callable from wasmtime hosts through `host:openvino-runtime@0.1.0` + `cognition-openvino-adapter-host`.  Wasm variant deferred to Phase 2B (No-blocked per §23 verdict — OpenVINO 2026.x CPU plugin requires AVX2 + xbyak). |
| §7 Common engine interface | **Adopted (two layers)** | The **portable** Layer-2 seam is `tegmentum:ai/inference` (WIT already in production, `wit/inference.wit`, consumed by piper/whisper/inflect). The **engine-specific** Layer-1 primitive for OpenVINO is `host:openvino-runtime@0.1.0` (landed 2026-09-02 at `wit-packages/host-openvino-runtime/`) parallel to `host:onnx-runtime@0.1.0` and siblings. The `Engine` + `LoadedModel` Rust traits in `xet-wasm/crates/cognition-runtime` remain the native-host contract |
| §8 Adapter mapping | **Shipped (Phase 1 conformance 2026-09-04)** | `cognition-openvino-adapter::OpenvinoEngine` with full `Engine` + `LoadedModel` trait impl; conformance suite passes at `crates/cognition-openvino-adapter/tests/conformance.rs`. Phase 1 non-blockers (warm inference bench, ONNX + IR paths) closed 2026-09-04. See line 140 in this file for the summary matrix entry marking Phase 0 + Phase 1 complete. |
| §9 Model sources | **Shipped 2026-09-14** | `ModelSource { Bytes, Files, Artifact }` + `ModelFormat { OpenvinoIr, Onnx, Custom }` + `ModelFile { name, data }` at `crates/cognition-openvino-adapter/src/model_source.rs`. `resolve_paired_ir()` unpacks the `.xml` + `.bin` sidecar into `(xml_bytes, bin_bytes)` for `ov_core_read_model_from_memory_buffer` without leaking the two-file detail to callers. `PairedIrError` categorises the four failure modes (not-Files, unresolved-artifact, wrong-format, missing-.xml, missing-.bin). 14 unit tests; full adapter suite 146/146 green. |
| §10 Manifest advertisement | **Shipped** | `cognition_id::RuntimeRequirement::openvino()` returns `cognition:openvino` alongside the four earlier blessed runtimes (ort / tvm / executorch / litert); an ArtifactRecord can advertise `runtime = "cognition:openvino"` and the resolver's `Constraint::Require(engine)` filter picks it (freeform-string `RuntimeRequirement` — no enum widening needed).  Landed 2026-09-08. |
| §11 Device abstraction | **Shipped 2026-09-14** | `cognition_openvino_adapter::{DeviceClass, DeviceDescriptor, descriptors_from_raw_list}` at `crates/cognition-openvino-adapter/src/device.rs`. `MetaDevice::parse` roundtrips the raw AUTO/HETERO/MULTI strings. |
| §12–§13 AUTO / HETERO policy | **Shipped 2026-09-14** | `MetaDevice::{Auto, Hetero, Multi}` (typed builders) + `MetaDevice::parse` (round-trip parser); `ExecutionPolicy::render` in `src/policy.rs` picks a concrete device or an OpenVINO HETERO:... string depending on `allow_partitioning`. |
| §14 Performance goals | **Shipped 2026-09-14** | `ExecutionIntent { Latency, Throughput, Balanced, PowerEfficient }` in `src/intent.rs` normalizes the four public goals; `to_openvino_hint()` maps to the plugin's `PERFORMANCE_HINT`. Phase 4 CPU knobs already wire the plugin side. |
| §15 Inference request pool | **Shipped 2026-09-14 (Rust pool + config; FFI wiring queued)** | `RequestPool` + `RequestPoolConfig` at `src/request_pool.rs`; semaphore-backed lease pattern with `for_intent()` sizing (Latency=1, Throughput=4, Balanced=2, PowerEfficient=1) + `from_plugin_hint()` for `OPTIMAL_NUMBER_OF_INFER_REQUESTS`. Wiring the concrete `Vec<ov_infer_request_t*>` behind the pool remains a follow-on `real.rs` slice. |
| §16 Async | **Adopted** | The engine adapter trait is already async in xet-wasm |
| §17–§19 Tensor mapping / metadata / dynamic shapes | **Shipped 2026-09-14** | `TensorSlot / ModelSignature / TensorRole` at `src/tensor_meta.rs`; `Dim / DynamicShape` already carried `Fix / Dyn { min, max }`. Zero-copy on the infer path was already wired via `ov_tensor_create_from_host_ptr` in `real.rs`. |
| §20–§22 Compilation + cache | **Shipped 2026-09-14** | `with_cache_dir(...)` wires the plugin-managed `CACHE_DIR`; `CompileCacheKey::compute` computes the deterministic §22 key over model_digest + openvino_version + device_arch + driver + adapter_version with `\x1f` boundary sentinel. |
| §23–§26 Browser build | **Deferred (Phase 2B)** | Phase 0 verdict 2026-09-01: **No-blocked (hard)**. OpenVINO 2026.x CPU plugin requires AVX2; no wasi-sdk support in upstream CMake. Browser componentization deferred to a followup research arc; see `docs/spec/OPENVINO-UPSTREAM-SPIKE.md §5` for the load-bearing evidence. Native componentization (Phase 2N) proceeds unchanged |
| §27 Native device discovery | **Shipped 2026-09-04** | `OpenVinoEngine::list_available_devices()` wraps `ov_core_get_available_devices` (lazy — no startup cost when the engine isn't loaded); `descriptors_from_raw_list()` normalizes to DeviceDescriptor. |
| §28 NPU | **Out of scope (2026-09-15)** | Discovery already shipped (`OpenVinoEngine::npu_devices()` + `has_npu()`); end-to-end NPU inference validation is explicitly not on the roadmap. Discovery API stays for callers that want to know a device is there, but we will not be adding NPU dispatch, calibration, or hardware CI. |
| §29 GPU | **Out of scope (2026-09-15)** | Discovery already shipped (`OpenVinoEngine::gpu_devices()` + `has_gpu()`); end-to-end Intel GPU validation is explicitly not on the roadmap. Discovery API stays for enumeration; no dispatch, no hardware CI. |
| §30–§33 Engine selection + planner | **Shipped 2026-09-14** | `PerfDatabase / PlannerKey / pick_best` (`src/planner.rs`), `CandidateCost / ScoringPolicy` (`src/scoring.rs`), `EngineSelector / apply_selector` (`src/selector.rs`). Interactive/server-batch/laptop-background weight tables cover the three §31 workload profiles. |
| §34 GenAI | Non-goal (initially) | May inform internal impl per Decision 6 |
| §35 ExecuTorch composition | Non-goal (initially) | Do not block v1 |
| §36–§37 Errors + fallback | **Shipped 2026-09-14** | `InferenceError` with the thirteen §36 categories at `src/error.rs`; `is_retriable_on_fallback()` drives §37 fallback policy; `classify_engine_error()` bridges from `cognition_runtime::EngineError`; `FallbackChain` at `src/policy.rs` orders retries by DeviceClass. |
| §38–§39 Telemetry + profiling | **Shipped 2026-09-14** | `TelemetryEvent { Load, Compile, Infer, Evict }` + `Telemetry` sink trait at `src/telemetry.rs`; `NullTelemetry` (default) and `RecordingTelemetry` (test/dev) both in-tree. |
| §40–§43 Security / limits / threading / memory | **Shipped 2026-09-14** | `ArtifactCheck / ArtifactFormat / RejectionReason` at `src/security.rs` (size + format + digest); `ResourceLimits / LimitViolation / MemoryReport` at `src/limits.rs` (thread budget, concurrency, compile time, tensor bytes). |
| §44–§45 Model lifecycle + eviction | **Shipped 2026-09-14** | `LifecycleState` with the eight §44 states + `can_transition_to()` (forward-only); `EvictionInfo / EvictionPolicy / pick_eviction` at `src/lifecycle.rs` weight idle time, reload cost, memory, expected reuse. |
| §46 Versioning | **Shipped 2026-09-14** | `VersionRecord::for_this_build(model_version)` at `src/metadata.rs` tracks the five-tuple: engine_interface, adapter, runtime, model, compiled_cache_schema. |
| §47–§49 Upstream / build reproducibility / CI | **Shipped 2026-09-14** | `BuildInfo::for_this_build` at `src/build_info.rs` snapshots OPENVINO_VERSION/COMMIT + EMSCRIPTEN + CMAKE range + COMPILE_OPTIONS with `to_json()` for SBOM. `CI_MATRIX` + `CI_PHASES` + `render_matrix_plan` at `src/ci.rs` capture the §49 target × phase grid. |
| §50–§55 Conformance / models / correctness / cross-engine / browser / hardware tests | **§50/§53 live; §54/§55 test-matrix scaffold shipped 2026-09-14** | `crates/cognition-openvino-adapter/tests/conformance.rs` (Phase 1 conformance) and `crates/cognition-cross-engine-tests/tests/ort_vs_openvino_mobilenet_argmax.rs` (§53) both pass. §54 browser matrix at `tests/browser_matrix.rs` (11 `#[ignore]`-gated cases behind `OPENVINO_BROWSER_TESTS=1`, ready for Phase 2B revival). §55 hardware matrix at `tests/hardware_matrix.rs` (13 gated cases across CPU/GPU/NPU tiers behind `OPENVINO_HW_{CPU,GPU,NPU}=1`, hard rule enforced: NPU cases must run against real hardware). |
| §56–§57 Benchmarks | **Shipped 2026-09-14 (harness + driver)** | `BenchResults` + `render_bench_table` + `win_loss_summary` at `src/bench.rs`; concrete driver binary at `src/bin/openvino-bench.rs` (`cargo run --bin openvino-bench` → §56 table; `--json` → machine-readable rollup). |
| §58 Distribution / lazy load | **Adopted** | Component discovery already lazy in xet-wasm |
| §59–§60 Component metadata | **Shipped 2026-09-14** | `ComponentMetadata::for_this_build` at `src/metadata.rs` with every §59 field (engine_id, name, adapter_version, runtime_version, target, features, formats, supported_element_types, supported_devices). `to_json()` emits the exact §60 shape. |
| §61–§64 JS / Rust / CLI / planner diagnostics | **Shipped 2026-09-14 (Rust surface + rendering)** | `render_engines_table / render_engine_detail / render_planner_explain / explain_selection` at `src/diagnostics.rs`. The Rust text-shape emitters produce the exact §63 + §64 example output; JS front-end wire (§61) still binds through the existing `cognition-openvino-adapter-host` — no new hookup work. |
| §65 Implementation phases | **Adopted** | Canonical — mirrored in §0.3 |
| §66 Milestones (M1–M4) | **Adopted** | Acceptance gates |
| §67 Acceptance criteria | **Adopted** | Initial-release bar |
| §68–§69 Perf + binary-size acceptance | **Adopted** | Budgets set post-Phase-0 measurement, not before |
| §70 Design decisions | **Adopted** | Load-bearing — do not revisit without spec amendment |
| §71 Spike open questions | **Shipped 2026-09-14** | All fifteen questions answered inline in §71 with pointers to `crates/cognition-openvino-adapter/src/*.rs` and `docs/spec/OPENVINO-UPSTREAM-SPIKE.md §5`. Wasm-lane questions (Q1-Q3, Q5, Q7, Q11) marked N/A per Phase 2B verdict. |
| §72 First implementation sequence | **Adopted** | Do not deviate |
| §73 Final target architecture | **Adopted** | Success picture |
| §74 Product principle | **Adopted** | Frames every trade-off |

---

# 1. Executive Summary

Cognition shall add OpenVINO as a first-class inference engine.

The purpose of the integration is not to expose the OpenVINO API through Cognition. The purpose is to allow Cognition to transparently use OpenVINO when it is the best available implementation for executing a model.

Applications should continue to interact with Cognition using model- and task-oriented APIs:

```javascript
const model = await cognition.model("tegmentum://vision/resnet50");
const result = await model.run(input);
```

or:

```javascript
const result = await cognition.classify(image);
```

Applications must not normally need to specify:

```text
OpenVINO
CPU
GPU
NPU
AUTO
HETERO
IR
ONNX frontend
number of streams
inference requests
precision hints
device priorities
```

These are execution concerns owned by Cognition.

OpenVINO adds three important capabilities to Cognition:

1. an additional high-performance CPU inference implementation;
2. optimized access to Intel GPU and NPU hardware on native hosts;
3. another portable WebAssembly inference engine for browser execution.

The OpenVINO integration shall conform to the same Cognition engine contract as ORT, TVM, ExecuTorch, LiteRT, and future engines.

No OpenVINO-specific types may leak into the public Cognition task API.

---

# 2. Goals

The implementation SHALL:

* make OpenVINO a pluggable Cognition inference engine;
* support model loading and inference through the common Cognition engine interface;
* support OpenVINO's native CPU backend;
* support Intel GPU and Intel NPU execution where available;
* support an OpenVINO WebAssembly build for browser/portable CPU inference;
* allow Cognition to query OpenVINO capabilities;
* allow Cognition to select OpenVINO automatically;
* support explicit OpenVINO selection for debugging and benchmarking;
* support compiled-model caching;
* support OpenVINO IR where practical;
* support ONNX through the OpenVINO frontend where included;
* expose execution telemetry through Cognition's generic telemetry system;
* permit OpenVINO to participate in Cognition engine benchmarking and selection;
* maintain identical application semantics regardless of execution engine;
* avoid dependency on OpenVINO's JavaScript API;
* avoid dependency on OpenVINO's Python API;
* isolate upstream OpenVINO implementation details behind a component boundary.

---

# 3. Non-Goals

The first implementation SHALL NOT attempt to reproduce the complete OpenVINO SDK.

Specifically, Cognition shall not initially expose:

* the OpenVINO Python API;
* the OpenVINO JavaScript API;
* OpenVINO Model Server;
* OpenVINO notebooks;
* OpenVINO CLI tools;
* arbitrary OpenVINO plugin configuration;
* every OpenVINO property as a Cognition property;
* OpenVINO GenAI as a public Cognition API;
* OpenVINO preprocessing as the primary Cognition preprocessing abstraction;
* OpenVINO tokenization APIs;
* OpenVINO-specific model-management concepts.

These may be used internally when technically advantageous.

---

# 4. Architectural Principle

The architectural relationship is:

```text
Application
    |
    v
Cognition task/model API
    |
    v
Cognition model planner
    |
    v
Cognition engine abstraction
    |
    +-----------+-----------+-------------+-----------+
    |           |           |             |           |
   ORT         TVM      ExecuTorch      LiteRT    OpenVINO
                                                    |
                                    +---------------+---------------+
                                    |               |               |
                                   CPU             GPU             NPU
```

OpenVINO SHALL NOT sit above Cognition.

Incorrect:

```text
Application
    |
OpenVINO API
    |
Cognition
```

Correct:

```text
Application
    |
Cognition
    |
OpenVINO
```

Cognition owns policy.

OpenVINO owns execution.

---

# 5. Repository Layout

Recommended initial repository layout:

```text
cognition/
  crates/
    cognition-core/
    cognition-engine/
    cognition-model/
    cognition-planner/
    cognition-cache/
    cognition-telemetry/

  engines/
    ort/
    tvm/
    executorch/
    litert/
    openvino/
      Cargo.toml
      README.md

      src/
        lib.rs
        engine.rs
        model.rs
        tensor.rs
        device.rs
        properties.rs
        errors.rs
        cache.rs
        telemetry.rs

      native/
        CMakeLists.txt
        shim/
          cognition_openvino.cpp
          cognition_openvino.h

      wasm/
        build-openvino.sh
        cmake/
        patches/

      wit/
        openvino-engine.wit

      tests/
        unit/
        integration/
        conformance/
        models/

      benchmarks/
```

If engines remain independent repositories, use:

```text
cognition-openvino
```

The public engine contract should still live in the central Cognition repository.

---

# 6. Runtime Variants

Two OpenVINO execution variants SHALL exist.

## 6.1 OpenVINO Wasm

Target:

```text
wasm32
```

Primary environments:

```text
Browser
Node
WasmOS
generic component hosts
```

Initial device:

```text
CPU
```

This runtime is built from OpenVINO using its Emscripten-supported WebAssembly build path.

The generated JavaScript API SHALL NOT form part of the Cognition implementation contract.

Where possible, Cognition shall bind directly to the compiled runtime through:

```text
C/C++ ABI
    ↓
thin shim
    ↓
component adapter
    ↓
Cognition WIT
```

The browser variant should eventually be distributed as a WebAssembly component or componentized module rather than an Emscripten application bundle.

---

## 6.2 OpenVINO Native

Targets include:

```text
x86_64-linux
x86_64-windows
aarch64-linux where supported
other supported OpenVINO hosts
```

Available devices may include:

```text
CPU
GPU
NPU
AUTO
HETERO
```

Cognition should dynamically determine available devices.

Do not assume that Intel hardware implies that all OpenVINO device plugins are operational.

For example:

```text
Intel CPU present
≠
NPU available
```

Device availability must be determined at runtime.

---

# 7. Common Engine Interface

OpenVINO SHALL implement the generic Cognition inference-engine contract.

A representative WIT definition:

```wit
package tegmentum:cognition@0.1.0;

interface inference-engine {
    enum element-type {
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
        f32,
        f64,
        bf16
    }

    record tensor-shape {
        dimensions: list<u64>,
    }

    record tensor-description {
        name: option<string>,
        element-type: element-type,
        shape: tensor-shape,
    }

    resource tensor {
        description: func() -> tensor-description;
        bytes: func() -> list<u8>;
    }

    enum performance-goal {
        latency,
        throughput,
        balanced,
        power-efficient,
    }

    record compile-options {
        device: option<string>,
        performance: option<performance-goal>,
    }

    resource model {
        inputs: func() -> list<tensor-description>;
        outputs: func() -> list<tensor-description>;

        infer: func(
            inputs: list<borrow<tensor>>
        ) -> result<list<tensor>, inference-error>;
    }

    load: func(
        model: model-source,
        options: compile-options
    ) -> result<model, inference-error>;

    capabilities: func() -> engine-capabilities;
}
```

The exact shared Cognition WIT contract should take precedence if already implemented.

OpenVINO-specific additions should not be added unless they represent concepts useful to multiple engines.

---

# 8. OpenVINO Engine Adapter

The adapter maps Cognition concepts onto OpenVINO concepts.

```text
Cognition                  OpenVINO

model-source           ->  ov::Core::read_model()
compile                 ->  ov::Core::compile_model()
model                   ->  ov::CompiledModel
request                 ->  ov::InferRequest
tensor                  ->  ov::Tensor
device discovery        ->  ov::Core::get_available_devices()
properties              ->  Core/device properties
```

The adapter should use OpenVINO's C++ API internally unless the C API provides a clearly superior ABI stability boundary.

A thin C-compatible shim is recommended around the required C++ API surface.

Example:

```cpp
typedef struct cognition_ov_core cognition_ov_core;
typedef struct cognition_ov_model cognition_ov_model;
typedef struct cognition_ov_compiled_model cognition_ov_compiled_model;
typedef struct cognition_ov_request cognition_ov_request;

int cognition_ov_core_create(cognition_ov_core **out);

int cognition_ov_model_read(
    cognition_ov_core *core,
    const void *bytes,
    size_t length,
    cognition_ov_model **out);

int cognition_ov_compile(
    cognition_ov_core *core,
    cognition_ov_model *model,
    const char *device,
    cognition_ov_compiled_model **out);
```

Do not mirror the entire OpenVINO API.

The shim should be deliberately tiny.

---

# 9. Model Sources

The OpenVINO engine should initially accept:

```text
OpenVINO IR
ONNX
```

depending on compiled frontend availability.

Potential later formats include formats accepted through additional OpenVINO frontends.

Cognition should represent the source abstractly:

```rust
enum ModelSource {
    Bytes {
        format: ModelFormat,
        data: Bytes,
    },

    Files {
        format: ModelFormat,
        files: Vec<ModelFile>,
    },

    Artifact(ModelArtifact),
}
```

OpenVINO IR must account for the traditional pairing:

```text
model.xml
model.bin
```

Cognition model packaging should hide this two-file representation.

Example logical model:

```text
tegmentum://models/resnet50
```

may resolve internally to:

```text
manifest
 ├── model.xml
 └── model.bin
```

Applications must never be required to manually coordinate those artifacts.

---

# 10. Tegmentum Model Manifest Integration

The Cognition model manifest should advertise compatible engines.

Example:

```toml
[model]
id = "tegmentum://vision/resnet50"
task = "image-classification"

[[artifact]]
format = "onnx"
digest = "sha256:..."

[artifact.compatibility]
engines = ["ort", "openvino", "tvm"]

[[artifact]]
format = "openvino-ir"
digest = "sha256:..."

[artifact.compatibility]
engines = ["openvino"]
```

The planner can then choose:

```text
OpenVINO IR → OpenVINO
```

or:

```text
ONNX → ORT
ONNX → OpenVINO
ONNX → TVM
```

depending on target capabilities and observed performance.

---

# 11. Device Abstraction

OpenVINO exposes hardware devices.

Cognition should expose a normalized device taxonomy.

Example internal representation:

```rust
enum DeviceClass {
    Cpu,
    Gpu,
    Npu,
    Accelerator,
    Remote,
}
```

A device descriptor might be:

```rust
struct DeviceDescriptor {
    id: DeviceId,
    class: DeviceClass,
    vendor: Option<String>,
    architecture: Option<String>,
    memory_bytes: Option<u64>,
    engine: EngineId,
    engine_device: String,
}
```

OpenVINO mapping examples:

```text
CPU    -> cpu
GPU    -> gpu
GPU.0  -> gpu
NPU    -> npu
```

The raw OpenVINO device identifier can remain available internally:

```text
engine_device = "NPU"
```

but application policy should operate on normalized Cognition properties whenever possible.

---

# 12. AUTO and HETERO

OpenVINO provides its own device-selection mechanisms.

Cognition also has an execution planner.

These two layers must not accidentally fight each other.

Default policy:

```text
Cognition selects the engine.

Cognition selects the broad device policy.

OpenVINO may optimize within the selected OpenVINO domain.
```

For example:

```text
Cognition:
    engine = OpenVINO
    goal = throughput
    allowed devices = GPU, CPU
```

may map to:

```text
AUTO:GPU,CPU
```

However, Cognition should not blindly use OpenVINO AUTO everywhere.

Otherwise:

```text
Cognition planner
    ↓
OpenVINO AUTO planner
    ↓
unknown final device
```

would make performance decisions difficult to understand and benchmark.

Therefore two modes should exist internally:

```text
deterministic selection
openvino-managed selection
```

Benchmarking and reproducibility should default to deterministic selection.

Convenience execution may permit AUTO.

---

# 13. Heterogeneous Execution

HETERO should initially be treated as an advanced OpenVINO capability.

Do not expose:

```javascript
device: "HETERO:GPU,CPU"
```

through the normal public Cognition API.

Instead represent intent:

```rust
ExecutionPolicy {
    allow_partitioning: true,
    preferred_devices: [Gpu, Cpu],
}
```

The OpenVINO adapter may then choose HETERO if appropriate.

This keeps OpenVINO terminology out of application code.

---

# 14. Performance Goals

Cognition shall normalize execution intent.

Suggested public goals:

```text
latency
throughput
balanced
power-efficient
```

OpenVINO mapping:

```text
Cognition latency
    → OpenVINO LATENCY

Cognition throughput
    → OpenVINO THROUGHPUT

Cognition balanced
    → backend defaults or planner-selected hints

Cognition power-efficient
    → planner preference toward NPU where suitable
```

Do not expose every OpenVINO performance knob as part of the public API.

---

# 15. Inference Requests

OpenVINO uses infer requests to permit asynchronous and concurrent execution.

The Cognition adapter should maintain an inference-request pool per compiled model.

Conceptually:

```text
CompiledModel
    |
    +-- request 0
    +-- request 1
    +-- request 2
    +-- request 3
```

Pool size should be determined by:

```text
device capabilities
performance goal
Cognition concurrency
backend recommendations
memory pressure
```

The first implementation may use one request per active invocation.

The second implementation should pool requests.

---

# 16. Asynchrony

The Cognition API should be async-first.

Example:

```rust
async fn infer(
    &self,
    inputs: &[Tensor]
) -> Result<Vec<Tensor>>;
```

OpenVINO asynchronous requests should be integrated where beneficial.

Do not introduce blocking behavior into the browser API merely because some underlying OpenVINO calls are synchronous.

Browser bindings should integrate with Cognition's existing async/JSPI strategy.

---

# 17. Tensor Mapping

Tensor conversion is a major performance boundary.

The adapter SHALL avoid unnecessary copies.

Ideal path:

```text
Cognition tensor memory
        |
        v
OpenVINO tensor view
        |
        v
inference
```

rather than:

```text
Cognition tensor
   ↓ copy
Rust vector
   ↓ copy
C buffer
   ↓ copy
OpenVINO tensor
```

The adapter must investigate whether `ov::Tensor` can safely wrap externally allocated memory for supported element types.

Where zero-copy is possible:

```text
Cognition-owned memory
        ↕
OpenVINO tensor
```

Where it is not possible, exactly one conversion/copy should normally occur.

Tensor conversion benchmarks are mandatory.

---

# 18. Tensor Metadata

The engine adapter must preserve:

```text
element type
shape
rank
strides where relevant
input/output name
dynamic dimensions
```

Cognition must not infer input semantics from names such as:

```text
input_ids
pixel_values
attention_mask
```

Semantic interpretation belongs to the model/task layer, not the OpenVINO adapter.

---

# 19. Dynamic Shapes

OpenVINO supports dynamic model shapes.

The engine contract must distinguish:

```text
static dimension
dynamic dimension
bounded dimension
```

If the common Cognition tensor description does not yet support dynamic shapes, extend the common abstraction rather than creating OpenVINO-only metadata.

Example:

```rust
enum Dimension {
    Static(u64),
    Dynamic,
    Range {
        min: u64,
        max: Option<u64>,
    },
}
```

---

# 20. Compilation

OpenVINO distinguishes model reading from model compilation.

Cognition should reflect this internally:

```text
artifact
    ↓
logical model
    ↓
OpenVINO read_model
    ↓
OpenVINO model
    ↓
compile_model(device, properties)
    ↓
compiled model
```

Compilation may be expensive.

Compiled models should therefore be cacheable where OpenVINO and platform constraints permit.

---

# 21. Compilation Cache

Cognition should construct a deterministic cache key.

Example:

```text
SHA256(
    model_digest
    || openvino_version
    || device_architecture
    || device_driver_version
    || compile_options
    || cognition_adapter_version
)
```

Cache entry:

```text
cognition-cache/
  openvino/
    <cache-key>/
      manifest.cbor
      compiled-model.blob
```

The manifest should include:

```text
model hash
engine version
adapter version
device
architecture
driver
properties
creation timestamp
compatibility metadata
```

Cognition's broader content-addressed/Xet model infrastructure should own distribution of immutable model artifacts.

Compiled artifacts should generally be treated as machine/device-specific derivatives rather than canonical model artifacts.

---

# 22. Cache Safety

Never load a compiled artifact solely because its model hash matches.

The cache key must also include the execution environment.

At minimum:

```text
OpenVINO version
plugin version if distinguishable
device architecture
relevant driver/compiler version
compilation configuration
```

NPU compilation artifacts are particularly sensitive to runtime/compiler compatibility.

---

# 23. Browser Build

> **Amendment 2026-09-01 — no Emscripten.** Upstream OpenVINO
> supports an Emscripten build producing WebAssembly artifacts.
> Cognition will treat that build as a **reference and
> documentation source only**. The Cognition browser artifact
> will be built as a WebAssembly Component from the start, via
> wasi-sdk + a C ABI shim + a component adapter — the same
> "Path D" precedent set by `~/git/llama-cpp-rs` for ggml-webgpu
> (see auto-memory `phase_2_path_d_state`). The multi-phase
> A→B→C→D descent originally sketched below is retired; the
> intermediate Phase-A "Emscripten output that we later strip
> Emscripten from" step is skipped.

Target architecture (final, and starting point):

```text
OpenVINO C++ core
      |
      | built with wasi-sdk (wasm32-wasip2), NOT Emscripten
      v
C ABI shim (thin — mirrors §8's cognition_ov_* surface)
      |
      v
component adapter (wit-bindgen)
      |
      v
Cognition WIT (see §7)
      |
      v
Cognition
```

Explicitly rejected:

```text
Cognition
   |
JavaScript
   |
Emscripten generated JS
   |
OpenVINO Wasm
```

Not tolerated even for a spike. Decision 3 (§70) forbids treating
the Emscripten JavaScript API as an architectural dependency; this
amendment closes the "temporary spike" loophole that would have
made it easy to accidentally do so.

Reference use of the Emscripten build is permitted only as:

- a source of build recipes (which CMake options, which source
  files, which subset of frontends);
- a functional oracle to diff results against for correctness
  tests;
- documentation for open questions §71.11 (do OpenVINO's browser
  CPU kernels materially differ from our other runtimes).

Reproducing the upstream Emscripten build is therefore permitted
in Phase 0 as reference material but is **not** the Cognition
browser artifact.

## Phase-0-plus research spike (added by 2026-09-01 amendment)

Because the "just componentize the Emscripten output" path is
retired, Phase 0 gains a research subtask: determine how much of
OpenVINO's build system assumes Emscripten. Concrete unknowns:

- does OpenVINO's CMake accept `wasm32-wasip2` / wasi-sdk directly,
  or does it hard-assume Emscripten toolchain files;
- which OpenVINO backends (CPU plugin, transformations) actually
  compile under wasi-sdk without patches;
- what pthread/atomics/exception-handling assumptions block a
  clean wasi-p2 build;
- whether any OpenVINO subsystems still depend on the browser
  DOM (they should not, but verify);
- what shim surface the CPU plugin actually needs (subset of
  libc + a filesystem stub is likely enough).

The answers determine whether Phase 2 is a straightforward
component wrap (weeks) or a substantial port comparable to the
llama-cpp Path D arc (months). This estimate must be produced
before committing engineering time to Phase 2.

---

# 24. Browser Feature Profile

The browser build should initially contain the minimum viable runtime.

Candidate disabled features include anything unrelated to:

```text
model parsing
graph transformation
CPU inference
required threading
required SIMD
```

Explicitly evaluate disabling:

```text
GPU plugin
NPU plugin
Python
samples
tests
model server functionality
unneeded frontends
development tools
unused transformations
```

Do not assume upstream default WebAssembly size is acceptable.

Binary-size reduction is an explicit deliverable.

---

# 25. Browser CPU Backend

The browser OpenVINO implementation should initially advertise:

```text
engine: openvino
device: wasm-cpu
```

It should not claim:

```text
GPU
NPU
```

unless Cognition has built an explicit bridge to such devices.

WebGPU acceleration, if eventually added, should be represented as a distinct capability rather than inferred from OpenVINO itself.

---

# 26. Wasm Features

Benchmark builds should evaluate:

```text
Wasm SIMD
threads
memory64 where relevant
bulk memory
relaxed SIMD where available
```

Build variants may include:

```text
baseline
simd
simd+threads
```

Cognition capability negotiation can select the strongest compatible artifact.

For browsers without required thread isolation settings, a non-threaded build must remain usable.

---

# 27. Native Device Discovery

On native startup or first use:

```text
ov::Core
    ↓
enumerate available devices
    ↓
query device properties
    ↓
normalize into Cognition DeviceDescriptor
```

Device discovery must be lazy.

Cognition startup should not pay OpenVINO initialization cost unless the engine is needed or engine discovery is explicitly requested.

---

# 28. Intel NPU

NPU support is one of the primary strategic reasons to add OpenVINO.

The adapter should detect:

```text
NPU plugin availability
driver availability
supported model
available memory
runtime/compiler version
```

Failure to use the NPU must not cause model execution to fail if policy permits fallback.

Example:

```text
preferred:
    NPU

fallback:
    CPU
```

The planner may choose:

```text
OpenVINO/NPU
```

for power-sensitive local inference even where:

```text
ORT/CPU
```

has comparable raw latency.

Engine ranking therefore must not consider latency alone.

---

# 29. GPU Execution

OpenVINO GPU support should be available through the native adapter where supported.

The device descriptor must distinguish multiple GPUs:

```text
GPU.0
GPU.1
```

Cognition should preserve individual physical identities while presenting normalized capabilities.

Example:

```rust
DeviceDescriptor {
    id: "openvino:GPU.1",
    class: Gpu,
    vendor: Some("Intel"),
    ...
}
```

---

# 30. Engine Selection

The Cognition planner chooses among compatible engine/device pairs.

Candidate set:

```text
ORT/CPU
ORT/WebGPU
TVM/CPU
TVM/WebGPU
ExecuTorch/CPU
LiteRT/CPU
OpenVINO/CPU
OpenVINO/GPU
OpenVINO/NPU
```

Selection should consider:

```text
model compatibility
target platform
hardware availability
historical benchmark data
latency objective
throughput objective
power objective
memory consumption
initialization cost
model compilation cost
cached compiled artifact availability
binary/runtime availability
```

---

# 31. Engine Selection Score

A candidate scoring model could be:

```text
score =
    execution_cost
  + initialization_cost
  + compilation_cost
  + memory_penalty
  + energy_penalty
  + compatibility_penalty
```

with weights selected according to policy.

For interactive inference:

```text
latency >> throughput
```

For server batch execution:

```text
throughput >> startup
```

For laptop/background AI:

```text
energy may strongly favor NPU
```

---

# 32. Learned Performance

Cognition should eventually retain empirical performance observations.

Example:

```text
model:
    resnet50

machine:
    intel-core-ultra-...

observations:

    ORT/CPU:
        p50 = 12.4 ms

    OpenVINO/CPU:
        p50 = 8.9 ms

    OpenVINO/NPU:
        p50 = 6.1 ms
        power = lower
```

Future execution may then prefer the observed winner.

This should integrate with the general Cognition runtime-selection framework rather than be specific to OpenVINO.

---

# 33. Explicit Engine Selection

Developers need a debugging escape hatch.

Example:

```javascript
const model = await cognition.model(id, {
    engine: "openvino"
});
```

and possibly:

```javascript
const model = await cognition.model(id, {
    engine: "openvino",
    device: "npu"
});
```

This is an advanced API.

Normal documentation should emphasize automatic selection.

---

# 34. OpenVINO GenAI

OpenVINO GenAI should not initially be exposed directly.

Cognition already intends to own semantic operations such as:

```text
generate
chat
embed
transcribe
classify
detect
segment
```

Therefore:

```text
Cognition generate()
```

must not become:

```text
OpenVINO GenAI generate()
```

at the API level.

However, the implementation team should evaluate OpenVINO GenAI for reusable internal implementation techniques.

Potentially useful functionality includes:

```text
LLM graph optimizations
KV cache management
paged attention
continuous batching
token generation scheduling
optimized Intel execution
```

If OpenVINO GenAI materially outperforms Cognition's generic generation pipeline on Intel devices, Cognition may implement an internal specialized execution path.

The semantic API must remain Cognition's.

---

# 35. ExecuTorch Interaction

OpenVINO may also function as an execution backend beneath ExecuTorch.

Cognition therefore must not assume engines always form a flat graph.

Possible execution graph:

```text
Cognition
    ↓
ExecuTorch program
    ↓
OpenVINO delegate/backend
    ↓
Intel NPU
```

This raises an important distinction:

```text
model runtime
vs.
hardware execution provider
```

The planner should eventually support compositional execution paths.

However, initial OpenVINO implementation should remain a direct engine implementation.

Do not block version 1 on generalized multi-engine composition.

---

# 36. Error Model

OpenVINO errors must map into generic Cognition errors.

Suggested categories:

```rust
enum InferenceError {
    UnsupportedModel,
    UnsupportedOperator,
    UnsupportedTensorType,
    InvalidInput,
    ShapeMismatch,
    DeviceUnavailable,
    DeviceLost,
    OutOfMemory,
    CompilationFailed,
    ModelLoadFailed,
    ExecutionFailed,
    RuntimeFailure,
    Cancelled,
}
```

OpenVINO diagnostics may be attached:

```rust
struct ErrorDetail {
    engine: "openvino",
    native_code: Option<String>,
    message: String,
}
```

Application code should normally switch on generic error categories.

---

# 37. Fallback

Engine failure should participate in Cognition fallback policy.

Example:

```text
try OpenVINO/NPU
    ↓ unsupported operation

try OpenVINO/GPU
    ↓ unavailable

try OpenVINO/CPU
    ↓ success
```

or:

```text
OpenVINO fails compilation
    ↓
ORT succeeds
```

Fallback policy must avoid repeated expensive failures.

Cache incompatibility observations:

```text
model X
+
OpenVINO NPU
+
hardware Y
=
unsupported
```

for the appropriate environment fingerprint.

---

# 38. Telemetry

OpenVINO telemetry shall use generic Cognition telemetry.

Required measurements:

```text
engine
engine version
device class
device identifier
model digest
model format

model load time
compile time
cache hit/miss
first inference latency
steady-state latency
input-copy time
output-copy time
memory usage where available

fallback occurrence
failure category
```

Example event:

```json
{
  "event": "cognition.inference",
  "engine": "openvino",
  "device": "npu",
  "model": "sha256:...",
  "compile_ms": 42.1,
  "inference_ms": 6.4,
  "cache": "hit"
}
```

Telemetry should make OpenVINO execution observable without requiring OpenVINO-specific diagnostics.

---

# 39. Profiling

Developer profiling should optionally expose engine-native data.

Example:

```javascript
const run = await model.run(input, {
    profile: true
});
```

Result:

```text
generic Cognition profile
+
optional OpenVINO detail
```

Native profiling data should be namespaced:

```text
engine.openvino.*
```

and not treated as stable public API.

---

# 40. Security

Models are untrusted inputs.

The OpenVINO component must therefore retain the normal Cognition/WasmOS isolation boundary where possible.

Browser:

```text
OpenVINO
inside Wasm sandbox
```

Native:

prefer:

```text
Cognition
    ↓ component/process boundary
OpenVINO worker
```

over arbitrary model parsing directly in the primary application process when isolation is available.

Model loading should enforce:

```text
artifact size limits
memory limits
execution limits
content hashes
known model formats
dependency integrity
```

No arbitrary native code embedded in a model should be accepted.

---

# 41. Resource Limits

The adapter should participate in Cognition resource governance.

Configurable limits:

```text
maximum model bytes
maximum tensor bytes
maximum total model memory
maximum compile time
maximum inference duration
maximum concurrent requests
maximum cache size
```

On WasmOS, these should map to existing resource/fuel controls where practical.

---

# 42. Threading

OpenVINO may internally use threads.

Cognition must avoid oversubscription.

Bad:

```text
Cognition executor: 16 threads
    ×
4 concurrent inferences
    ×
OpenVINO: 16 threads each
```

The adapter should allow Cognition to communicate available parallelism.

Engine-specific threading configuration should remain internal.

---

# 43. Memory Management

OpenVINO should not maintain an independent uncontrolled memory universe.

Cognition should account for:

```text
model bytes
compiled model memory
input tensors
output tensors
request pools
device allocations where observable
```

Browser memory pressure is particularly important.

On low-memory systems, the planner should be able to unload compiled models.

---

# 44. Model Lifecycle

Recommended lifecycle:

```text
UNRESOLVED
    ↓
FETCHED
    ↓
VERIFIED
    ↓
LOADED
    ↓
COMPILED
    ↓
READY
    ↓
EVICTABLE
    ↓
UNLOADED
```

The OpenVINO adapter owns:

```text
LOADED → COMPILED → READY
```

Cognition owns the entire lifecycle.

---

# 45. Model Eviction

Compiled OpenVINO models should be evictable under memory pressure.

Eviction order can consider:

```text
last access
reload cost
compile cost
model size
cached compiled artifact
expected reuse
```

Models with expensive NPU compilation may merit higher retention priority than models that can be cheaply recreated.

---

# 46. Versioning

Track separately:

```text
Cognition engine interface version
Cognition OpenVINO adapter version
OpenVINO runtime version
model artifact version
compiled-cache schema version
```

Do not bind Cognition's engine interface version to OpenVINO's release cycle.

---

# 47. Upstream Strategy

The integration should minimize changes to OpenVINO itself.

Preferred order:

1. build upstream OpenVINO;
2. wrap stable runtime API;
3. carry Cognition-specific code externally;
4. patch upstream only where necessary;
5. upstream generally useful fixes when feasible.

Avoid creating a permanent large OpenVINO fork.

---

# 48. Build Reproducibility

The OpenVINO build must pin:

```text
OpenVINO source commit/tag
submodule revisions
Emscripten version
CMake version range
compiler options
Cognition adapter version
```

CI must be capable of reproducing shipped binaries.

Record an SBOM for release artifacts.

---

# 49. Continuous Integration

Required build matrix:

```text
Linux x86_64 native
Windows x86_64 native
Wasm browser baseline
Wasm browser SIMD
Wasm browser SIMD + threads
```

Additional targets may be added as supported.

CI should separate:

```text
build verification
unit tests
model conformance
performance regression
binary-size regression
```

---

# 50. Conformance Test Suite

Every Cognition engine should run the same core inference conformance tests.

OpenVINO must pass them.

Required areas:

```text
tensor types
tensor shapes
multiple inputs
multiple outputs
dynamic shapes
invalid input
deterministic inference
concurrent inference
model load/unload
cache behavior
errors
```

---

# 51. Reference Models

Select a deliberately small cross-engine test corpus.

Example categories:

```text
MNIST-like classifier
small convolutional network
MobileNet
ResNet subset/full model
small transformer encoder
embedding model
small object detector
```

Requirements:

```text
known outputs
permissive licensing
small enough for CI where possible
supported by ORT
supported by OpenVINO
preferably supported by TVM
```

This allows direct engine comparison.

---

# 52. Numerical Correctness

Do not require bit-identical results where hardware/compiler differences make that unrealistic.

Specify tolerances:

```text
absolute error
relative error
top-k agreement
task-level correctness
```

Different tolerances may be appropriate for:

```text
FP32
FP16
BF16
INT8
```

Conformance should verify semantics rather than accidental floating-point implementation details.

---

# 53. Cross-Engine Tests

For each compatible model:

```text
reference output
    |
    +-- ORT
    +-- TVM
    +-- OpenVINO
```

Verify:

```text
shape agreement
type compatibility
numerical tolerance
task output equivalence
```

This suite should become one of Cognition's most important regression assets.

---

# 54. Browser Tests

Browser matrix should include current stable:

```text
Chromium
Firefox
Safari where compatible
```

Validate:

```text
basic Wasm execution
SIMD capability
threaded/non-threaded behavior
memory growth
model fetching
model cache
worker execution
JSPI integration where applicable
```

Browser tests must not rely solely on Node.

---

# 55. Native Hardware Tests

Maintain or acquire test hosts representing:

```text
Intel CPU only
Intel CPU + integrated GPU
Intel Core Ultra with NPU
```

At minimum the NPU integration requires real hardware CI or periodic hardware validation.

Mocking an NPU is insufficient for release qualification.

---

# 56. Benchmark Suite

Compare:

```text
ORT
TVM
OpenVINO
```

on identical models.

Later add:

```text
LiteRT
ExecuTorch
```

Measurements:

```text
runtime binary size
model load time
compile time
cold start
warm inference
p50
p95
p99
throughput
peak memory
steady memory
input conversion cost
output conversion cost
cache effectiveness
```

For native Intel hardware also compare:

```text
OpenVINO CPU
OpenVINO GPU
OpenVINO NPU
```

---

# 57. Browser Benchmark Questions

The browser experiment must answer:

1. Is OpenVINO/Wasm materially faster than ORT/Wasm on any important workloads?
2. Is it materially slower?
3. How large is the runtime?
4. What is startup cost?
5. What is compilation/loading cost?
6. How does memory consumption compare?
7. Do SIMD and threads materially help?
8. Does OpenVINO support models that another Cognition engine does not?
9. Does shipping OpenVINO increase the total browser payload unjustifiably?

OpenVINO does not automatically deserve browser runtime inclusion merely because it can compile to Wasm.

It must earn its place.

---

# 58. Runtime Distribution

Do not eagerly ship every Cognition engine to every application.

Use capability-based lazy loading.

Example:

```text
cognition.js
    30 KB

user requests model
    ↓
planner chooses OpenVINO
    ↓
load cognition-openvino component
```

This is particularly important if OpenVINO's Wasm binary is large.

---

# 59. Component Metadata

The OpenVINO component should expose immutable metadata.

Example:

```text
name
version
engine-id
supported-formats
supported-element-types
supported-devices
build-features
runtime-version
```

This aligns with Cognition's broader model/component metadata strategy.

---

# 60. Proposed Metadata

Example:

```json
{
  "engine": "openvino",
  "adapterVersion": "0.1.0",
  "runtimeVersion": "2026.2",
  "target": "wasm32",
  "features": [
    "cpu",
    "simd"
  ],
  "formats": [
    "onnx",
    "openvino-ir"
  ]
}
```

---

# 61. JavaScript API

No OpenVINO-specific browser API should be required.

Correct:

```javascript
import { cognition } from "@tegmentum/cognition";

const model = await cognition.model(
    "tegmentum://vision/resnet50"
);

const result = await model.run(image);
```

Debug:

```javascript
const model = await cognition.model(
    "tegmentum://vision/resnet50",
    {
        engine: "openvino"
    }
);
```

Advanced:

```javascript
const model = await cognition.model(
    "tegmentum://vision/resnet50",
    {
        engine: "openvino",
        device: "npu"
    }
);
```

No:

```javascript
new openvino.Core()
```

in normal Cognition application code.

---

# 62. Rust API

Representative internal usage:

```rust
let model = cognition
    .model("tegmentum://vision/resnet50")
    .await?;

let output = model.infer(input).await?;
```

Advanced:

```rust
let model = cognition
    .model_with_options(
        id,
        ModelOptions {
            engine: Some("openvino".into()),
            device: Some(DeviceClass::Npu),
            ..Default::default()
        },
    )
    .await?;
```

---

# 63. CLI

Cognition tooling should support inspection.

Examples:

```bash
cognition engines
```

```text
ENGINE       AVAILABLE    DEVICES
ort          yes          cpu
tvm          yes          cpu
openvino     yes          cpu,gpu,npu
```

```bash
cognition engine openvino
```

```text
OpenVINO
Runtime: 2026.x
Devices:
  CPU
  GPU.0
  NPU
```

Benchmark:

```bash
cognition bench model.onnx --engines ort,openvino,tvm
```

---

# 64. Planner Diagnostics

Developers should be able to ask:

```bash
cognition explain tegmentum://vision/resnet50
```

Example:

```text
Selected:
  OpenVINO / NPU

Reason:
  model supports OpenVINO
  NPU available
  compiled artifact cached
  latency profile: 6.2 ms
  power policy: preferred

Alternatives:
  OpenVINO / CPU     9.0 ms
  ORT / CPU         12.1 ms
```

This is preferable to opaque "magic" automatic selection.

---

# 65. Implementation Phases

## Phase 0 — Upstream Validation

Objective:

prove the upstream runtime works on required targets.

Tasks:

```text
build native OpenVINO
build official OpenVINO WebAssembly target
run one known model
record binary sizes
record dependencies
document required patches
```

Deliverable:

```text
OPENVINO-UPSTREAM-SPIKE.md
```

Exit criteria:

one native and one browser inference succeed.

---

## Phase 1 — Minimal Engine Adapter

Implement:

```text
Core creation
model loading
model compilation
input discovery
output discovery
tensor conversion
synchronous inference
error translation
```

CPU only.

Support:

```text
ONNX
OpenVINO IR
```

where practical.

Exit criteria:

OpenVINO passes basic Cognition engine conformance tests.

---

## Phase 2 — Component Boundary

Replace temporary direct integration with the Cognition component interface.

Deliver:

```text
cognition-openvino.wasm
```

or equivalent engine component artifact.

No JavaScript-facing OpenVINO API.

Exit criteria:

Cognition loads OpenVINO using exactly the same engine mechanism as other backends.

---

## Phase 3 — Browser Optimization

Tasks:

```text
remove unnecessary Emscripten runtime dependencies
strip unused OpenVINO functionality
enable SIMD
evaluate threads
reduce binary size
optimize tensor copies
lazy-load runtime
```

Exit criteria:

production-quality browser execution.

---

## Phase 4 — Native CPU

Implement optimized native CPU support.

Tasks:

```text
native plugin packaging
thread controls
cache support
request pooling
performance hints
```

Exit criteria:

stable native CPU engine.

---

## Phase 5 — GPU

Add Intel GPU discovery and execution.

Tasks:

```text
device enumeration
plugin loading
GPU properties
multi-GPU IDs
fallback
testing
```

Exit criteria:

validated execution on supported Intel GPU hardware.

---

## Phase 6 — NPU

Add Intel NPU.

Tasks:

```text
NPU discovery
driver validation
model compatibility
NPU compile cache
fallback
hardware CI
power/performance measurements
```

Exit criteria:

reliable transparent NPU inference on supported Core Ultra hardware.

---

## Phase 7 — Planner Integration

OpenVINO participates in automatic selection.

Tasks:

```text
candidate generation
engine/device scoring
benchmark storage
failure memory
power policy
cache-aware selection
```

Exit criteria:

automatic selection can choose OpenVINO when appropriate without explicit application configuration.

---

## Phase 8 — Advanced OpenVINO Features

Evaluate:

```text
AUTO
HETERO
batching
async request pools
GenAI internals
ExecuTorch/OpenVINO composition
advanced quantization
```

These are optimizations rather than prerequisites for initial support.

---

# 66. Milestones

## M1 — Hello World

```text
ONNX
 ↓
Cognition
 ↓
OpenVINO
 ↓
CPU
 ↓
correct tensor
```

Must work both natively and in browser.

---

## M2 — No OpenVINO Leakage

This:

```javascript
await cognition.classify(image);
```

may execute using OpenVINO.

Application cannot tell unless it asks telemetry.

This is a major architectural acceptance criterion.

---

## M3 — Browser Competitive

OpenVINO/Wasm has complete benchmark data against ORT and TVM.

A decision is made whether to ship the browser backend broadly or only on demand.

---

## M4 — Intel Acceleration

Same application:

```javascript
await cognition.classify(image);
```

executes:

```text
browser → OpenVINO/Wasm CPU
desktop Intel CPU → OpenVINO CPU
Core Ultra → OpenVINO NPU
```

without application changes.

---

# 67. Acceptance Criteria

OpenVINO support is complete for the initial release when:

* OpenVINO implements the Cognition engine interface;
* no OpenVINO API is required by applications;
* ONNX inference works through the adapter;
* OpenVINO IR inference works if included in scope;
* tensors are correctly mapped;
* dynamic shape behavior is defined;
* engine errors map to Cognition errors;
* browser inference works;
* native CPU inference works;
* engine capabilities are discoverable;
* the runtime is lazily loaded;
* model and runtime versions participate in cache identity;
* cross-engine correctness tests pass;
* benchmark results exist for ORT vs TVM vs OpenVINO;
* binary size is tracked by CI;
* OpenVINO can be explicitly selected for diagnostics;
* OpenVINO can be automatically selected by the planner after planner integration;
* documentation contains no requirement for ordinary users to understand OpenVINO configuration.

GPU and NPU may ship as subsequent capability milestones without blocking initial CPU support.

---

# 68. Performance Acceptance Criteria

No fixed absolute performance target should initially be imposed because results are workload dependent.

Instead require:

```text
No accidental copies in common tensor paths where zero-copy is available.

No >10% unexplained regression between releases.

Runtime initialization measured.

Compilation cost measured.

Cold and warm inference measured.

Browser binary size measured.

Memory use measured.

All measurements compared against ORT.
```

Any significant regression blocks release until understood.

---

# 69. Binary-Size Acceptance Criteria

The project must track:

```text
raw Wasm bytes
compressed transfer bytes
runtime supporting files
total lazy-loaded bytes
```

A CI budget should be established after the Phase 0 spike.

Do not set an arbitrary budget before measuring the current upstream build.

The important constraint is:

> OpenVINO must not be loaded unless Cognition intends to use it.

---

# 70. Design Decisions

## Decision 1

**OpenVINO is a Cognition engine, not a Cognition API.**

Rationale:

Applications want inference, not inference-framework configuration.

---

## Decision 2

**The browser and native implementations share one logical engine identity.**

Rationale:

They provide the same model execution semantics while exposing different device capabilities.

---

## Decision 3

**OpenVINO's generated JavaScript API is not an architectural dependency.**

Rationale:

Cognition's JS interface should bind to Cognition, not OpenVINO.

---

## Decision 4

**Intel NPU support is a primary goal.**

Rationale:

It gives Cognition a capability not adequately represented by CPU-only browser engines.

---

## Decision 5

**Cognition remains the top-level planner.**

Rationale:

OpenVINO AUTO should not supersede cross-engine selection.

---

## Decision 6

**OpenVINO GenAI is implementation material, not the public abstraction.**

Rationale:

Cognition already owns task semantics.

---

## Decision 7

**OpenVINO must compete empirically with existing engines.**

Rationale:

Additional backend complexity is justified by measurable compatibility, performance, hardware access, or efficiency.

---

# 71. Open Questions to Resolve During Spike

The implementation spike should answer these experimentally rather than through extended architectural debate.

**Status: all Phase 0 answers landed 2026-09-01 (Q1–Q7) and 2026-09-14 (Q8–Q15). See `docs/spec/OPENVINO-UPSTREAM-SPIKE.md §5` for the verdict; the answers below are the concise pointers.**

1. **What is the smallest practical OpenVINO WebAssembly runtime?** — **N/A**. Phase 2B is No-blocked (hard): OpenVINO 2026.x CPU plugin requires AVX2 that wasm32 SIMD cannot provide (see §23 verdict).

2. **Which OpenVINO frontends survive the WebAssembly build cleanly?** — **N/A** for the same reason as Q1.

3. **Can we load ONNX directly in the WebAssembly build?** — **N/A** (Phase 2B blocked). ONNX loading in the *native* build is shipped (`ov_core_read_model_from_memory_buffer` path in `crates/cognition-openvino-adapter/src/real.rs`).

4. **Can OpenVINO tensors wrap Cognition-owned Wasm memory without copies?** — **Yes on native**: `ov_tensor_create_from_host_ptr` is the zero-copy path and is what `real.rs` uses on the infer path. Browser answer remains N/A.

5. **What Emscripten runtime machinery remains after componentization?** — **N/A** (Phase 2B deferred).

6. **Can the runtime be built under WASI directly, or is Emscripten currently required?** — **Neither today**; upstream OpenVINO has no first-class Wasm support (Phase 0 verdict `docs/spec/OPENVINO-UPSTREAM-SPIKE.md §5`).

7. **How hard is componentization of the resulting Wasm artifact?** — **N/A** (no Wasm build to componentize).

8. **What threading assumptions does OpenVINO make?** — Documented in §42. The plugin uses its own internal thread pool sized by `NUM_STREAMS × INFERENCE_NUM_THREADS`. Cognition prevents oversubscription through `ResourceLimits::total_thread_budget` (`crates/cognition-openvino-adapter/src/limits.rs`) — the adapter refuses a stream × thread product that exceeds the budget.

9. **What is the actual performance delta against Cognition ORT?** — On Apple Silicon CPU, MobileNetV2 warm-p50 is ~3.4 ms for OpenVINO vs ~12.4 ms for ORT (~3.6× faster). See `crates/cognition-openvino-adapter/tests/warm_inference_bench.rs` and the sample table emitted by `cargo run --bin openvino-bench`.

10. **What is the actual runtime-size delta against Cognition ORT?** — On the same platform the native OpenVINO shared library is ~27 MB vs ~8.4 MB for ORT. The bench driver reports `runtime_binary_bytes` per row (`BenchResults::runtime_binary_bytes`).

11. **Does OpenVINO's browser CPU implementation use kernels that materially differ from our other runtimes?** — **N/A** (Phase 2B).

12. **Can compiled-model export/import be used uniformly across CPU, GPU, and NPU?** — Yes across CPU and GPU via `CACHE_DIR`; NPU exports carry an extra device-fingerprint constraint (driver version). `CompileCacheKey` in `src/lib.rs` bakes both into the key.

13. **What environment data must participate in compiled-cache keys?** — Model digest, OpenVINO version, device architecture, driver version, adapter version. Shipped as the `CompileCacheKey::compute` inputs and enforced by the `\x1f` boundary sentinel test.

14. **What OpenVINO functionality can be completely removed from the Cognition build?** — On native: GenAI helper package (§34 non-goal), Python bindings, JavaScript bindings, sample apps. The `build.rs` build script uses `pkg-config` and only pulls the C API dylib.

15. **Does OpenVINO provide enough device metadata for Cognition's generic planner?** — Yes. `DeviceProperties::has_capability` + `OpenVinoEngine::list_available_devices` cover the planner's needs (`OPTIMIZATION_CAPABILITIES`, `FULL_DEVICE_NAME`). `descriptors_from_raw_list` normalizes into the cross-engine `DeviceDescriptor` shape.

---

# 72. Recommended First Implementation Sequence

The first development iteration should be deliberately narrow:

```text
1. Pin current OpenVINO.

2. Build native upstream unchanged.

3. Build WebAssembly upstream unchanged.

4. Choose a tiny ONNX reference model.

5. Run inference with OpenVINO directly.

6. Build the minimal C ABI shim.

7. Implement cognition-openvino Engine.

8. Map Cognition tensors.

9. Run the common engine conformance suite.

10. Run the same model through ORT.

11. Benchmark:
      load
      compile
      inference
      memory
      binary size

12. Componentize.

13. Remove generated JS from the architectural path.

14. Optimize Wasm build.

15. Add native device enumeration.

16. Add Intel GPU.

17. Add Intel NPU.

18. Integrate planner selection.
```

Do not start with GenAI.

Do not start with AUTO.

Do not start with HETERO.

Do not start with every OpenVINO frontend.

Get:

```text
tensor → model → tensor
```

working through the common Cognition abstraction first.

---

# 73. Final Target Architecture

The completed architecture should look like:

```text
                       Application
                            |
                            v
                  +-------------------+
                  |     Cognition     |
                  | task/model API    |
                  +---------+---------+
                            |
                            v
                  +-------------------+
                  | Model Resolver    |
                  +---------+---------+
                            |
                            v
                  +-------------------+
                  | Execution Planner |
                  +---------+---------+
                            |
       +--------------------+----------------------+
       |                    |                      |
       v                    v                      v
   +-------+             +-------+             +----------+
   |  ORT  |             |  TVM  |             | OpenVINO |
   +-------+             +-------+             +----+-----+
                                                   |
                              +--------------------+-------------------+
                              |                    |                   |
                              v                    v                   v
                           +-----+              +-----+             +-----+
                           | CPU |              | GPU |             | NPU |
                           +-----+              +-----+             +-----+
```

In a browser:

```text
Application
    ↓
Cognition
    ↓
planner
    ↓
OpenVINO component
    ↓
Wasm CPU
```

On a Core Ultra machine:

```text
Application
    ↓
Cognition
    ↓
planner
    ↓
OpenVINO
    ↓
Intel NPU
```

The application code remains the same.

That is the principal success condition of the integration.

---

# 74. Product Principle

The OpenVINO integration should reinforce Cognition's central proposition:

> Acquiring a model, preparing it, choosing an engine, selecting hardware, transforming inputs, and executing inference are infrastructure concerns. They should not dominate the application code for the task the developer actually wants to perform.

OpenVINO therefore makes Cognition more capable without making Cognition more complicated.

A developer who simply wants to classify an image should still write something conceptually equivalent to:

```javascript
const result = await cognition.classify(image);
```

Whether that eventually executes:

```text
ORT on WebGPU
TVM on CPU
OpenVINO on an Intel NPU
ExecuTorch through a delegate
```

is something Cognition should determine.

The best OpenVINO integration is consequently one that most Cognition users never need to know exists.
