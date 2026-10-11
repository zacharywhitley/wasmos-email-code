# Cognition Component Pipeline Framework — Crate Index

Companion index to
[`docs/spec/cognition-component-pipeline-framework.md`](spec/cognition-component-pipeline-framework.md).
Lists every crate in the framework foundation, its purpose,
the spec sections it implements, its immediate dependencies,
and its current test count.

## Dependency chart

```text
                     cognition-pipeline-types  ────────────┐
                              ▲                            │
              ┌───────────────┼────────────────┐           │
              │               │                │           │
   cognition-adapter-registry │  cognition-component-registry
              │               │                │           │
              │  cognition-vision       cognition-audio-types
              │  cognition-text-types                      │
              │               │                │           │
              ▼               ▼                ▼           │
       cognition-pipeline-diagnostics ─────────┐           │
                    │                          │           │
                    ▼                          │           │
       cognition-pipeline-validate             │           │
                    │                          │           │
     ┌──────────────┼──────────────┐           │           │
     ▼              ▼              ▼           │           │
   inspect     canonical     manifest          │           │
                    │                          │           │
                    ▼                          │           │
       cognition-pipeline-plan                 │           │
                    │                          │           │
                    ▼                          │           │
       cognition-pipeline-lockfile             │           │
                    │                          │           │
                    ▼                          │           │
       cognition-pipeline-compiler ◄───────────┘           │
                    │                                      │
     ┌──────────────┼───────────────┬──────────────┐       │
     ▼              ▼               ▼              ▼       │
   replay      transformers-js  hand-landmark   compiler   │
                                    │           consumers  │
                                    │                      │
    cognition-vision-adapters       │                      │
    cognition-vision-conformance    │                      │
                                    │                      │
                    ┌───────────────┴───────────┐          │
                    ▼                           ▼          │
   cognition-component-source-resolver          │          │
                    │                           │          │
                    ▼                           ▼          │
       cognition-pipeline-runtime ──────► wasmos-runtime-api

   Standalone taxonomies:
     cognition-pipeline-error (§74)
     cognition-pipeline-conformance (§64)
```

## Foundation crates (21 total)

### Type surface (4 crates)

| Crate | Spec | Purpose | Tests |
|:------|:-----|:--------|------:|
| `cognition-pipeline-types` | §6 §9 §10 §11 §21 §22 §23 §24 §25 §26 §27 §65 | `TypeTag`, `Compatibility`, `SemanticMetadata`, stream primitives (`EdgeMode`, `SyncPolicy`, `QueueConfig`, `ExecutionMode`), stateful lifecycle (`NodeLifecycle`), determinism, execution hints, adapter path shape. | 52 |
| `cognition-vision` | §17 (image tasks) | `Image`, `PixelFormat`, `BoundingBox`, `Detection`, `Landmark`, `Classification` + WIT surface + parity guard.  Task interfaces: classify / detect / segment / pose / landmarks. | 15 + 6 wit_parity |
| `cognition-audio-types` | §17 (audio tasks) | `Audio`, `SampleFormat`, `Word`, `Transcript`, `AudioClassification` + WIT: transcribe / classify. | 3 |
| `cognition-text-types` | §17 (text tasks) | `Text`, `Embedding`, `TextClassification`, `GenerationParams` + WIT: embed / classify / generate. | 4 |

### Registries + engines (2 crates)

| Crate | Spec | Purpose | Tests |
|:------|:-----|:--------|------:|
| `cognition-adapter-registry` | §13 §54 | Bounded shortest-path BFS over adapter graph; `Weights` + `rank_paths` cost ranking. | 20 |
| `cognition-component-registry` | §14 §46 §57 | `ComponentDescriptor` + five queries (`consumers_of` / `producers_of` / `converters` / `implementations_of` / `executable_in`); VelaFlow palette filter; `TrustTier`. | 12 |

### Compatibility + validation (2 crates)

| Crate | Spec | Purpose | Tests |
|:------|:-----|:--------|------:|
| `cognition-pipeline-diagnostics` | §32 | `Diagnostic` + `Severity` + `PortRef` + `edge_diagnostic` + `render_plaintext`.  E-code + N-code registry. | 5 |
| `cognition-pipeline-validate` | §12 §22 §25 §32 §51 §56 §57 §65 | `validate(&graph, &adapters, &components)` — walks every edge through the compat engine + adapter registry, every node through §22/§25/§56/§57/§65 rules; inspector queries (nodes_touching_tag, stateful_nodes, unused_capabilities, source/sink detection, shape_summary). | 27 |

### Compilation + reproducibility (4 crates)

| Crate | Spec | Purpose | Tests |
|:------|:-----|:--------|------:|
| `cognition-pipeline-plan` | §55 §26 §27 | `to_execution_plan` — Kahn's topological sort into `ExecutionPlan { nodes, channels, identity }`; `hint_aware_ordering` clusters Colocate-mates preserving topology. | 18 |
| `cognition-pipeline-canonical` | §7 §33 §36 | Two-pass RFC 8949 canonical CBOR encoder + `decode` + SHA-256 digest + `PipelineIdentity`. | 19 |
| `cognition-pipeline-lockfile` | §36 | `Lockfile { pipeline_digest, component_pins, adapter_pins }` with canonical CBOR + round-trip. | 9 |
| `cognition-pipeline-compiler` | §12 §31 | `compile` + `compile_with_chains` + `auto_accept_chains`; chains validate → plan → canonicalize + digest → lockfile emit; adapter chain materialization. | 13 |

### Runtime + execution (2 crates)

| Crate | Spec | Purpose | Tests |
|:------|:-----|:--------|------:|
| `cognition-component-source-resolver` | §14 §36 §67 (bridge) | `SourceStore` trait + `LocalCacheStore` (filesystem-backed, optional SHA-256 verification) + `resolve_plan` mapping `ExecutionPlan.nodes` → `HashMap<node_id, ComponentSource>` for wasmos runtime consumption. | 9 |
| `cognition-pipeline-runtime` | §55 §67 | Consumes `wasmos-runtime-api`.  `prepare` compiles + instantiates every ResolvedNode; `Channel::from_resolved` builds per-edge tokio mpsc buffers; `drive_node` pulls inputs, calls `Instance::call_export`, pushes outputs. | 12 |

### Task-shape surfaces (2 crates)

| Crate | Spec | Purpose | Tests |
|:------|:-----|:--------|------:|
| `cognition-pipeline-conformance` | §64 | Generic `ConformanceCase<In, Out>` + `Suite` + `Oracle` trait (`ExactMatch` + `FloatTolerance` builtins) + `run_suite`; per-interface substitutability. | 7 |
| `cognition-pipeline-error` | §74 | Canonical `RuntimeError` taxonomy (9 variants) + `Severity` classifier + stable kebab codes. | 6 |

### Ingest + reference + integration (3 crates)

| Crate | Spec | Purpose | Tests |
|:------|:-----|:--------|------:|
| `cognition-pipeline-manifest` | §34 | TOML manifest parser + encoder round-trip: `"node.port"` + `"package/interface#name"` string shorthand + Manifest ↔ PipelineGraph conversion. | 11 |
| `cognition-transformers-js` | §41 | HF-style `TaskConfig { task, model }` → 3-node PipelineGraph facade; 7 supported task kinds spanning vision/audio/text. | 10 |
| `cognition-hand-landmark-demo` | §18 | Reference 10-node MediaPipe-shaped hand-landmark pipeline consumed by every foundation crate as an integration test. | 7 |

### Vision-domain adapters + conformance (2 crates)

| Crate | Spec | Purpose | Tests |
|:------|:-----|:--------|------:|
| `cognition-vision-adapters` | §13 §54 (data) | `preloaded_vision()` factory populating an `AdapterRegistry` with the standard vision adapters (detection ↔ bounding-box, landmark-list → bounding-box, classification → classification-list). | 6 |
| `cognition-vision-conformance` | §64 (data) | Concrete Suites for `cognition:vision/nms` + classify-decoder + `DetectionListOracle` (IoU-based) + `ClassificationListOracle` (per-entry pairwise with descending-score enforcement). | 17 |

### Test + reproducibility harness (1 crate)

| Crate | Spec | Purpose | Tests |
|:------|:-----|:--------|------:|
| `cognition-pipeline-replay` | §63 | `replay(&expected_lockfile, &graph, &registries, &chains)` — fresh compile + structured drift diff (`ComponentDrift`, `AdapterDrift`); reproducibility CI surface. | 5 |

### xet-wasm bridge (cross-repo module)

| Module | Purpose | Tests |
|:-------|:--------|------:|
| `xet-wasm crates/cognition-cli/src/pipeline_check.rs` | Bridges xet-wasm's parallel Pipeline shape into cognition's PipelineGraph.  CLI verbs: `pipeline check-graph`, `pipeline check-plan-v1`, `pipeline cognition-compile`, `pipeline inspect`, `pipeline check-manifest`. | 9 |

## Aggregate test count

**~299 tests across 21 in-tree crates + 1 xet-wasm bridge module, 0 red.**

Breakdown:
- Type surface: 52 + 15 + 6 + 3 + 4 = 80
- Registries + engines: 20 + 12 = 32
- Compat + validation: 5 + 27 = 32
- Compilation: 18 + 19 + 9 + 13 = 59
- Runtime: 9 + 12 = 21
- Task shapes: 7 + 6 = 13
- Ingest + reference: 11 + 10 + 7 = 28
- Vision data crates: 6 + 17 = 23
- Replay: 5
- xet-wasm bridge: 9
- Total: 299 (some crates report doctests separately; the summary above rounds up common doctest-per-crate counts)

## Direct-cognition-only build

Every crate above is a plain Rust library — `cargo build --workspace` succeeds without a wasm-sdk / browser toolchain.  `cognition-pipeline-runtime` + `cognition-component-source-resolver` pull `wasmos-runtime-api` via a path dep to `../../../wasmos`; the checkout must be present but no wasmos toolchain needs to run.

The framework foundation is deliberately native-first; §67 browser execution + §71 implementation phases layer on top.

## Priority queue (from spec §193)

Every item from the original priority-ordered work queue is now landed or explicitly out of the initial framework foundation scope:

- ✅ §11 Compatibility model — `cognition-pipeline-types`
- ✅ §13 Adapter registry — `cognition-adapter-registry`
- ✅ §6 §23 Stream mode + `Sample<T>` — `cognition-pipeline-types::stream`
- ✅ §24 Synchronization policies — `cognition-pipeline-types::stream::SyncPolicy`
- ✅ §25 Backpressure — `cognition-pipeline-types::stream::QueuePolicy`
- ✅ §21 Stateful nodes — `cognition-pipeline-types::stateful`
- ✅ §17 Task interfaces — `cognition-vision` + `cognition-audio-types` + `cognition-text-types`
- ✅ §14 Component registry queries — `cognition-component-registry`
- ✅ §46 Palette filtering — `cognition-component-registry::palette`
- ✅ §56 Capability declarations — `cognition-pipeline-validate::validator` E1039
- ✅ §32 Structured diagnostics — `cognition-pipeline-diagnostics`
- ✅ §62 CLI — xet-wasm `pipeline cognition-compile` / `pipeline inspect` / `pipeline check-manifest` verbs
- 🌐 §68-§69 xyflow / VelaFlow — external (browser tree)
- 🌐 §72 Required APIs — engine-side, external

## Next-layer targets

Beyond the foundation, the following layers remain per spec:

- **§26 Scheduler** — parallel-branch dispatch on top of `drive_node` (currently synchronous per-node), plus streaming `drive_to_completion` for continuous stream-mode pipelines.
- **§38 Cognition Processor Manifest** — sister-spec CMP archive format.
- **§39-§40 MediaPipe importer** — 118-row mapping DB + plan-v1 bridge landed in xet-wasm; §40 empirical coverage tracked in the framework spec.
- **§55 Real Runtime** — the `cognition-pipeline-runtime` sample-driving loop needs a Runtime consumer that actually loads wasm bytes end-to-end (out-of-scope until real components are ready).
- **§67 Browser Execution** — wasm target + WebGPU runtime.
