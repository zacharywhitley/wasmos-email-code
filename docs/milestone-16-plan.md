# Milestone 16 — First browser-side `wasi:nn` implementation

Scope: ship a `wasi:nn` satisfier as a wasm component backed by
cognition's existing `tvm-runtime-component` + `browser:webgpu@0.8.0`
compute stack. Where M14 landed the WebGPU compute path via a
cognition-authored `host:tvm-runtime` primitive and M15 rehomed the
underlying WebGPU WIT onto the org-wide shared `browser:webgpu`, M16
climbs one level up — consumers no longer import cognition's
provider-specific `tegmentum:ai/inference` or the layer-1
`host:tvm-runtime`; they import the standard `wasi:nn` interface, and
a new `wasi-nn-tvm-component` fans out to TVM + WebGPU under the hood.
**First browser-side `wasi:nn` implementation** — upstream reference
implementations (OpenVINO, ONNX, PyTorch, TensorFlow-Lite) live inside
wasmtime as host-linked native libraries; nothing satisfies `wasi:nn`
from *inside* wasm against a browser compute backend today.

This is a plan, not the work itself. Reads on top of
[`milestone-14-plan.md`](milestone-14-plan.md) (WebGPU compute path
authored + validated at composed-pipeline scale),
[`milestone-15-completion.md`](milestone-15-completion.md) (WebGPU WIT
rehomed onto browser-wit; §7 follow-ups gestured at this direction),
[`milestone-15-api-mapping.md`](milestone-15-api-mapping.md) (the
mechanical-mapping-table shape M16.2 repeats for a different pair of
WITs), and
[`docs/architecture.md`](architecture.md) Part II §6/§7/§20 (the
compute-target end-game M14/M15 executed; M16 adds the
*consumer-facing* standard-interface half).

Same discipline as M15: opinionated defaults, open questions flagged,
deliberate compression pressure. M16 has more spec-surface uncertainty
than M15 (WASI-NN is Phase 2 and still evolving; TVM's compile-first
model surface doesn't line up with WASI-NN's runtime-graph-load
contract), fewer runtime-integration unknowns (the M14+M15 stack is
proven; M16 is an adapter layer on top). Risk sources enumerated in
§5.

---

## 0. Motivation and framing

M14/M15 shipped a working WebGPU compute path with the following
integration shape:

```
consumer wasm  →  tegmentum:ai/inference  (cognition's portable capability)
                       ↓
              inference-provider-tvm.wasm
                       ↓  host:tvm-runtime/runtime@0.1.0
              tvm-runtime-component.wasm  (with WebGPU accelerator linked)
                       ↓  browser:webgpu/gpu@0.9.0
              JS satisfier  →  navigator.gpu / webgpu npm
```

Everything cognition-authored above `browser:webgpu` is a *tegmentum*
surface: `tegmentum:ai/inference` and `host:tvm-runtime` were both
designed inside cognition for cognition, matching decisions ADR-0004
records. Consumers who want to run an ML model on this stack today
must speak cognition's vocabulary — either the portable
`tegmentum:ai/inference` capability (which owns bundle-shape autodetect
and shape-generality reconciliation, but is not a spec that anyone
outside tegmentum tracks) or the layer-1 `host:tvm-runtime` primitive
(which is TVM-shaped and TVM-specific).

The **standard** interface for ML inference on wasm is
[WASI-NN](https://github.com/WebAssembly/wasi-nn). It has been Phase 2
in the WebAssembly CG since 2019 and is the single interface every
non-cognition wasm-ML consumer already imports — wasmtime ships four
backends (OpenVINO, ONNX-Runtime, PyTorch, TensorFlow-Lite); the WAMR
runtime ships more; a growing pile of downstream tools
(llamafile-style deployments, agent frameworks, edge-inference stacks)
target it. **What does not exist today: a browser-side WASI-NN
implementation.** Every satisfier ships as native code linked into a
non-browser runtime, because WebGPU (the only realistic browser-side
compute backend for wasm-linked ML today) requires JSPI-suspended
async host calls and no upstream backend has crossed that bridge.

M14+M15 crossed that bridge. M16 lifts what they built to the standard
interface, so cognition ships **the first browser-side `wasi:nn`
satisfier** without introducing a second inference stack — the wasi:nn
satisfier is a thin adapter over the tvm-runtime-component + WebGPU
compute path already in place.

Motivation is one-sentence: **cognition should be the reference point
for wasi:nn on the browser**, and that means shipping a satisfier
matching the spec's interface exactly, not asking the rest of the
ecosystem to learn `tegmentum:ai/inference`.

Post-composition shape:

```
consumer wasm  →  wasi:nn/{graph, inference, tensor, errors}@<pinned>
                       ↓  (satisfied by)
       wasi-nn-tvm-component.wasm   ← M16 deliverable
                       ↓  internally uses tegmentum:ai/inference OR host:tvm-runtime
              tvm-runtime-component.wasm  (unchanged from M14/M15)
                       ↓  browser:webgpu/gpu@0.9.0
              JS satisfier  (unchanged from M15)
```

Two-layer `wac plug`: WASI-NN consumer plugs into the M16 satisfier;
that satisfier's internal tvm/webgpu imports get plugged into the
existing M15 pipeline. Consumers see nothing but `wasi:nn`.

Cross-links:
[ADR-0004 (host:compute layered targets)](adr/0004-host-compute-targets.md),
[`docs/architecture.md`](architecture.md) Part II §6/§7/§20,
[`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit),
[WebAssembly/wasi-nn](https://github.com/WebAssembly/wasi-nn) —
the spec repo M16.1 pins,
[`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`](../../onnxruntime-wasm/IMPLEMENTATION_PLAN.md)
— the M17 candidate (second wasi:nn implementation, ORT-backed).

---

## 1. Non-goals

Explicit. If any of these looks like an M16 deliverable, that's scope
creep to push back on.

- **Not shipping on-device ONNX→TVM (or ONNX→WGSL) compilation.**
  WASI-NN's `graph::load` contract implies "runtime accepts model
  bytes, produces a graph handle" for encodings like `Onnx`,
  `Tensorflow`, etc. TVM is compile-first: models arrive as
  pre-lowered Relax-IR `.tar` artifacts produced offline by cognition's
  `tvm_compile.py` pipeline. M16 does not solve on-device compilation.
  It accepts *cognition's* compiled bundle shape as a custom encoding
  (see §5.1) and leaves standard-encoding support (Onnx, etc.) as a
  §7 follow-up.

- **Not implementing WASI-NN's `Tensorflow`, `PyTorch`, `Openvino`, or
  `TensorflowLite` encodings.** These are backend-specific; TVM doesn't
  eat their model formats natively. Rejecting each with
  `unsupported-operation` and a message pointing at the M16 encoding
  contract is the correct behaviour; M17-M19 candidates could add
  frontend adapters if warranted (see §7).

- **Not implementing WASI-NN's `execution-target::tpu`.** Cognition
  has no TPU pipeline. M16's satisfier maps `Cpu` → the existing
  base-world CPU dispatch and `Gpu` → the hybrid/full WebGPU variant;
  `Tpu` returns `unsupported-operation`.

- **Not upstreaming WASI-NN spec changes in this milestone.** M16 is
  a *consumer* of the spec-as-pinned. If the custom-encoding approach
  at 16.2 lands cleanly and the case for a spec-standard
  `PrecompiledArtifact` (or similar `Tvm`) encoding arm emerges, that
  becomes a §7.4 follow-up. Not blocking for M16.

- **Not deprecating cognition's existing surfaces.**
  `tegmentum:ai/inference` (portable capability) and `host:tvm-runtime`
  (Layer-1 TVM primitive) both continue to ship unchanged through
  M16. The wasi:nn satisfier is *additive* — a third consumer-facing
  surface next to the existing two. Deprecation, if it happens, is
  its own future decision informed by adoption.

- **Not implementing the ORT-backed wasi:nn satisfier.** That's
  M17-candidate work described in
  [`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`](../../onnxruntime-wasm/IMPLEMENTATION_PLAN.md)
  (629 lines, Phases 1-6). Compiling Microsoft's ORT to `wasm32-wasip2`
  with a custom WebGPU EP is a multi-month effort orthogonal to M16.
  Value of two independent satisfiers described at §7.1 — validating
  that the wasi:nn abstraction has real cross-backend portability at
  cognition's scale — informs M17 scoping *after* M16 ships.

- **Not retrofitting the wasi:nn satisfier onto other cognition
  workloads yet.** M16 ships the satisfier and a hand-authored
  consumer that exercises it end-to-end against the M15 VITS pipeline
  — enough to prove the shape and record MD5 regression. Migrating
  `inflect-component` (or Detect/Embed/Embed-e5) *off*
  `tegmentum:ai/inference` and onto `wasi:nn` is a separate,
  post-M16, per-workload decision. Not blocking for the "first
  browser-side wasi:nn implementation" claim, which is proven by the
  satisfier + smoke consumer alone.

- **Not designing a `wasi:nn`-based portable-capability replacement.**
  `tegmentum:ai/inference` owns non-wasi:nn concerns (metadata
  sidecars, bundle-shape autodetect, y-mask output truncation). WASI-NN
  is purely the compute-graph surface. Any future convergence is
  post-M16.

---

## 2. Definition of done

Milestone 16 is done when all of the following hold:

1. **`wasi:nn` spec vendored into cognition.** Byte-copied under
   `wit-packages/wasi-nn/` matching the neutral-package pattern
   `host-onnx-runtime` / `host-tvm-runtime` / `browser-webgpu` share,
   symlinked into `wit/deps/wasi-nn/`. Pinned to
   [`WebAssembly/wasi-nn`](https://github.com/WebAssembly/wasi-nn)
   commit `71320d95b8c6d43f9af7f44e18b1839db85d89b4` — tag
   `0.2.0-rc-2024-10-28` (spec has been quiet ~15 months at plan
   time; a stable pin). Package version: `wasi:nn@0.2.0-rc-2024-10-28`.
   README records the pin, matching
   `wit-packages/browser-webgpu/README.md`'s shape.

2. **API delta doc `docs/milestone-16-api-mapping.md` landed.** Same
   shape as `milestone-15-api-mapping.md`: cognition-side (tvm-runtime
   or the internal seam the satisfier consumes) → wasi:nn entity
   mapping, encoding-arm decision recorded, execution-target mapping
   recorded, tensor-dtype mapping recorded, error-variant mapping
   recorded. Serves as the mechanical checklist 16.3-16.7 execute
   against.

3. **New crate `crates/wasi-nn-tvm-component/`.** Exports the four
   `wasi:nn` interfaces confirmed at 16.1: `wasi:nn/tensor`,
   `wasi:nn/graph`, `wasi:nn/inference`, `wasi:nn/errors` (the
   spec-defined `world ml` shape, with `import` flipped to `export`
   because this crate satisfies the interface rather than consuming
   it). Imports either `host:tvm-runtime/runtime@0.1.0` or
   `tegmentum:ai/inference` (16.2 decides — recommendation:
   `host:tvm-runtime` direct). Ships a `wasmos-provider-manifest`
   custom section matching the existing provider crates' pattern.
   `cargo component build` produces a wasm under 2 MB (no
   accelerator/runtime code linked; the crate is pure adapter logic).

4. **`graph::load` accepts cognition's bundle envelope under the
   `autodetect` encoding arm.** Spec verification at 16.1 confirmed
   the encoding enum is **closed** (`openvino | onnx | tensorflow |
   pytorch | tensorflowlite | ggml | autodetect`) — no `Other` /
   custom / vendor arm. Per §5.1's revised recommendation, M16 ships
   Option C: consumers pass encoding `autodetect` and a
   `list<graph-builder>` whose first element is a cognition bundle-
   envelope (JSON, ~50-100 bytes, referencing a pre-compiled TVM
   `.tar` under the WASI preopen the existing `inference-provider-
   tvm` uses). The `autodetect` semantics are spec-lawful — the
   runtime picks how to interpret builders — so cognition's
   satisfier autodetecting "this is a TVM bundle envelope" honours
   the spec. All other encoding arms (`onnx`, `tensorflow`,
   `pytorch`, `openvino`, `tensorflowlite`, `ggml`) return
   `unsupported-operation` with a message pointing at cognition's
   compile-first contract and the M17 candidate for ONNX support.

5. **`graph.init-execution-context` + `graph-execution-context.compute`
   wired end-to-end.** Spec verification at 16.1 corrected the plan's
   original assumption: the current wasi:nn shape has **no separate
   `set-input` / `get-output`** — `compute(inputs: list<named-tensor>)
   -> result<list<named-tensor>, error>` is a single call over
   `named-tensor = tuple<string, tensor>` pairs. Adapter shape:
   `init-execution-context` returns a resource wrapping a fresh
   interpretation frame; `compute` (a) resolves each named input to
   a positional index via graph metadata, (b) marshals wasi:nn
   `tensor` (dimensions + tensor-type + data) into `host:tvm-runtime`
   positional inputs, (c) invokes `session.run(positional_tensors)`,
   (d) marshals positional outputs back to named-tensor outputs.
   Sync-in-WIT + async-in-WebGPU translation is transparently
   handled: JSPI suspension happens inside the tvm-runtime-component
   / browser:webgpu boundary already stabilized in M15, not at the
   wasi-nn-tvm-component seam. Multi-graph coexistence works via
   the M14.7 fork fix (per-load `_lib` proxy, canonicalized as
   `a6e4d3a`) plus the satisfier's graph→session mapping.

6. **`execution-target::gpu` routes through the WebGPU variant;
   `execution-target::cpu` routes through the base CPU variant;
   `execution-target::tpu` returns `unsupported-operation`.** The
   satisfier's graph-handle carries a device tag, and its internal
   `session::load` call picks the right runtime component under
   composition. May involve two composed satisfier artifacts
   (`wasi-nn-tvm-component-cpu.wasm` + `-webgpu.wasm`), or a single
   satisfier whose device-tag routes to one of two composed runtime
   components — 16.7 decides.

7. **`scripts/compose-runtime.sh` gains a `--provider=wasi-nn-tvm` (and
   likely `--provider=wasi-nn-tvm-webgpu` / `wasi-nn-tvm-webgpu-full`)
   variant.** Produces bit-clean composed artefacts:
   `inflect.adopt.wasi-nn-tvm.wasm` (or the per-device names).
   `wasm-tools component wit` on each reports `import wasi:nn/*` at
   the outermost surface; internally the tvm-runtime-component +
   browser:webgpu imports are already resolved by wac plug. Consumers
   of the composed artefact see nothing but wasi:nn.

8. **JS router path unchanged for the wasi:nn boundary.** wasi:nn is
   satisfied *inside* the wasm graph (by the M16 satisfier component
   via `wac plug`), so the JS-side stays exactly the M15 shape — the
   WebGPU router (`makeWebGpuRuntimeRouter`, 23 slots) is the only JS
   satisfier the composed artefact needs. Verified by a `wasm-tools
   component wit` sweep on the composed transpiled wasm reporting no
   outstanding wasi:nn imports.

9. **E2E smoke test: hand-authored wasi:nn consumer runs the M15
   VITS pipeline and reproduces baseline MD5.** New test at
   `web/test/adopt-wasi-nn-tvm.test.mjs` (parameterized across device
   variants). Consumer wasm authored in-tree (small Rust crate under
   `crates/wasi-nn-smoke-consumer/` or similar) exercises the wasi:nn
   API surface end-to-end. Hybrid variant: MD5
   `c6a70e9eb5c255851a4283bdd071dde8` (M14 baseline held by M15).
   Full-GPU: `371b01e85ab5c1358e2f6a2d98ccc11d`. Bit-stable 5/5 per
   variant. **Byte-transparent** — the wasi:nn adapter cannot alter
   the audio.

10. **Perf bench recorded.** `scripts/bench-wasi-nn-tvm.sh` (per
    device variant) — additional row(s) in
    `docs/perf-ort-vs-tvm.md` for the wasi:nn boundary shape.
    Expected shape: same `inference_median_ms` as M15's hybrid/full
    rows to within noise (the wasi:nn adapter adds no compute-path
    changes; overhead is set-input/get-output marshalling which is
    small relative to inference). Any material perf drift is a
    regression to investigate before completion.

11. **A completion doc `docs/milestone-16-completion.md`.**
    Reconciles plan vs. actual sub-task-by-sub-task in the shape of
    `milestone-15-completion.md`. Records: which contingencies (§5)
    fired, encoding-arm decision + rationale, mapping-table final
    shape, WASI-NN spec SHA pinned, any surprises during spec-repo
    interpretation.

**Non-goals for Milestone 16:** see §1. Not restated here.

---

## 3. Success and failure conditions

### Success

M16 succeeds cleanly when 16.1-16.11 all land ✅ and both composed
smoke tests reproduce the M15 MD5 baselines across 5 runs. Time
budget target: **~1-2 weeks focused agent time**. Wider band than
M15 because 16.1 (spec interpretation) and 16.2 (encoding-arm design)
are genuine unknowns; 16.3-16.9 are mechanical follow-through if 16.1
+ 16.2 land cleanly. Successful landing signals with a one-commit
`docs(milestone-16): completion` + a `docs/milestone-16-completion.md`
sibling to M15's.

### Partial success

If the CPU variant lands cleanly (16.1-16.7 for `execution-target::cpu`
routing through the base tvm-runtime-component) but the WebGPU variant
surfaces a new coexistence or composition bug, M16 ships the CPU
wasi:nn satisfier and files M16b for GPU parity. Mirrors M15's
hybrid-ships-first discipline. The "first browser-side wasi:nn
implementation" claim survives partial-success at CPU-only shape:
running wasi:nn *inside* a browser via a wasm satisfier is itself the
novelty; GPU acceleration compounds it.

### Failure — kick to M16b

The four failure classes that scope out to a follow-up milestone:

- **WASI-NN spec shape can't accommodate compile-first backends
  even with a custom encoding.** If 16.2's investigation shows that
  `graph::load(bytes, encoding, execution-target)` is
  structurally incompatible with cognition's bundle+sidecar model
  (e.g. the encoding-arm enum is closed to vendor extension in a way
  that can't be side-stepped without breaking wasi:nn conformance
  testing), M16 stops for a plan revision — either accept the M17-
  candidate ORT path as the first wasi:nn satisfier (ORT is
  runtime-graph-load-shaped natively), or file an upstream WASI-NN
  spec extension request and pause M16 pending its landing.

- **WASI-NN spec churn during M16 execution.** Phase-2 proposals
  can move between plan-and-completion. 16.1 pins a specific SHA;
  if that SHA is superseded mid-flight in a way that would leave M16
  landing against a stale interface (e.g. Phase 3 promotion changes
  interface names), stop, re-pin, and re-run 16.2 against the new
  shape. Time-box the re-work to 1 week; if longer, kick to M16b.

- **Multi-graph coexistence bug re-surfaces.** M14.7 established
  that multiple loaded models coexist under one composed runtime
  (encoder + decoder). The wasi:nn satisfier's graph→session mapping
  is fundamentally the same shape: N `graph::load` calls, N
  `session::load` calls under the hood, all sharing the composed
  runtime. If a new coexistence bug surfaces (e.g. the fork's per-load
  `_lib` proxy `a6e4d3a` doesn't cover a case the wasi:nn adapter's
  usage pattern introduces), fix at the fork level and re-run;
  wasi:nn semantics don't allow a single-graph-only degradation.

- **Regression MD5 drift.** If the wasi:nn-composed artefacts
  produce different audio bytes than M15's baseline and the cause
  isn't obviously in the marshalling adapter (positional-input order,
  tensor-dtype coercion), M16 stops for root-cause investigation
  before shipping — a silent numeric drift here would erode M14's
  correctness gate that M15 already reproduced byte-for-byte.

---

## 4. Sub-task ledger

Eleven sub-tasks + a completion doc. 16.1 + 16.2 are the load-bearing
decisions (spec pin + encoding-arm shape); 16.3-16.6 are the crate
scaffolding + adapter body; 16.7-16.10 are composition + regression +
perf; 16.11 wraps.

| # | Status | Notes |
| --- | --- | --- |
| 16.1 | ⏸ planned | Vendor `wasi:nn` WIT spec. Repo confirmed authoritative: `WebAssembly/wasi-nn` (Phase 2 CG proposal, 560+ stars). `bytecodealliance/wasi-nn` is Rust *bindings* (54-star consumer crate), not the spec source. Pin to `71320d95b8c6d43f9af7f44e18b1839db85d89b4` — tag `0.2.0-rc-2024-10-28`, main HEAD as of 2024-10-28, ~15 months quiet at plan time. Package: `wasi:nn@0.2.0-rc-2024-10-28`. Four interfaces confirmed: `tensor`, `graph`, `inference`, `errors` (all under `wasi:nn/`); spec-defined world: `world ml { import tensor; import graph; import inference; import errors; }` — cognition's satisfier declares a mirror world with `export` instead of `import`. Byte-copy under `wit-packages/wasi-nn/` + symlink into `wit/deps/wasi-nn/` + README with pinned SHA + version banner. `wasm-tools component wit wit/` resolves cleanly. Verify transitive `use` chains at execution — none expected against wasi:io per current shape but 16.1 walks the graph. Recommendation: submodule-style pin, never track HEAD; bumps land as fresh byte-copy + README SHA update. |
| 16.2 | ⏸ planned | API delta + adapter design. Deliverable: `docs/milestone-16-api-mapping.md` (mirroring `milestone-15-api-mapping.md`'s 415-line reference shape). Rows: (a) wasi:nn entity → cognition-side entity, (b) mapping kind (rename / restructure / new-behavior / dropped / synthesized), (c) marshalling notes. Load-bearing decisions inside 16.2: **(i) encoding-arm design** — pick from §5.1's five options (A: on-device ONNX→TVM, B: repurpose `onnx` + co-located sidecar, C: repurpose `autodetect` semantics, D: upstream a spec arm before shipping, E: fork wasi-nn WIT). Recommendation: **C** — `autodetect` is spec-lawful and honestly names cognition's satisfier's decision; alternative is upstream-then-ship (D) which blocks M16 on CG cadence. **(ii) internal-seam choice** — does the wasi-nn satisfier import `host:tvm-runtime/runtime@0.1.0` directly (thin adapter, closest to the compute) or `tegmentum:ai/inference` (adds bundle-shape autodetect + shape-generality reconciliation for free)? Recommendation: **direct `host:tvm-runtime` import** — the satisfier owns the wasi:nn shape and doesn't inherit tegmentum-specific bundle assumptions; the shape-reconciliation logic that `inference-provider-tvm` owns is decoupled from wasi:nn's model contract. **(iii) tensor-dtype mapping** — wasi:nn's `tensor-type` enum is `FP16, FP32, FP64, BF16, U8, I32, I64` (confirmed at 16.1). Cognition's `host:tvm-runtime` variant has FP32 / FP16 / I32 / I64 / U8 / I8 / U32. **Two mismatches**: wasi:nn adds FP64 + BF16 (cognition never emits these — return `invalid-argument` on set-input); wasi:nn lacks U32 (cognition's M14.6b patched-encoder emits U32 tokens — satisfier coerces wasi:nn `I32` → host `U32` transparently on the input path, honest at consumer level since VITS token IDs never overflow i32 positive range). Record the coercion in the mapping table. **(iv) error-variant mapping** — wasi:nn's `error-code` enum (9 arms including `invalid-argument`, `invalid-encoding`, `missing-memory`, `busy`, `runtime-error`, `unsupported-operation`, `too-large`, `not-found`, `security` — verify final list at 16.1) mapped from `host:tvm-runtime`'s `runtime-error` variant. **(v) execution-target mapping** — `cpu` / `gpu` / `tpu` (lowercase per current spec) → cognition's variant naming. Reject `tpu`. Per §5.5 recommendation 5.5.c: `gpu` routes to whichever WebGPU variant (hybrid or full) the composed satisfier was built against. |
| 16.3 | ⏸ planned | Scaffold `crates/wasi-nn-tvm-component/` — new crate matching the physical layout of `crates/inference-provider-tvm/`. `Cargo.toml` wit-deps: `wasi-nn` (from 16.1) + `host-tvm-runtime` (or per 16.2.ii seam decision). `wit/world.wit` local world declaration: `world wasi-nn-tvm { import host:tvm-runtime/runtime@0.1.0; export wasi:nn/tensor; export wasi:nn/graph; export wasi:nn/inference; export wasi:nn/errors; }`. `src/lib.rs` skeleton with `wasmos-provider-manifest` custom section matching sibling providers (ADR-0001 Decided #3 pattern). Empty `Guest` impls returning `unsupported-operation` — placeholder body. `cargo component build` produces a wasm; `wasm-tools component wit` on it confirms the interface shape. No functionality yet; 16.4-16.6 fill in. |
| 16.4 | ⏸ planned | Implement `graph::load` adapter. Wire wasi:nn's `load(builder: list<graph-builder>, encoding: graph-encoding, target: execution-target) -> result<graph, error>` where `graph-builder = list<u8>` to cognition's `host:tvm-runtime` session-load pattern. Encoding switch: **`autodetect` arm** (per 16.2.i decision) — expects a single-element `builder` list whose bytes are a JSON bundle envelope (~50-100 bytes). Envelope schema (16.4 finalizes, kept additive): `{"tvm-bundle-ref": {"tar-path": "encoder.tar", "graph-name": "encoder"}}` — the satisfier reads the `.tar` from the WASI preopen the existing `inference-provider-tvm` uses (matching M7 preopen pattern; `INFLECT_MODEL_DIR` override honoured), hands bytes to `host:tvm-runtime` `session::load(bytes)`, caches session handle + device tag + graph metadata on the returned `graph` resource. All other encoding arms (`onnx`, `tensorflow`, `pytorch`, `openvino`, `tensorflowlite`, `ggml`) return `unsupported-operation` with a message pointing at cognition's compile-first contract and the §7.1 M17-candidate ORT path for `onnx` support. Envelope schema **additive** — v1 ships bundle-ref only; a future `{"tvm-bundle-inline": {"tar-bytes": <base64>, ...}}` variant addresses §5.8's in-memory contingency without breaking v1 consumers. |
| 16.5 | ⏸ planned | Implement `graph-execution-context.compute` adapter (single-call shape confirmed at 16.1 — no separate `set-input`/`get-output`). `graph.init-execution-context() -> result<graph-execution-context, error>` returns a resource wrapping a fresh interpretation frame around the loaded graph's session; frame carries per-context input/output buffers separate from the session. `graph-execution-context.compute(inputs: list<named-tensor>) -> result<list<named-tensor>, error>` where `named-tensor = tuple<string, tensor>`: (a) resolves each input `string` name to a positional index via graph metadata (sidecar `graph-io.json`-shape parsed at load time; standard VITS shape uses names like `tokens`/`lengths`/`sequence-length`), (b) marshals wasi:nn `tensor` (dimensions + tensor-type + data) into `host:tvm-runtime` positional tensors (dtype coercion per 16.2.iii), (c) invokes `session.run(positional_tensors)` — this is where the JSPI suspension chain fires when the underlying variant is WebGPU-backed, transparently to wasi:nn's sync WIT contract, (d) marshals positional outputs back to wasi:nn `named-tensor` list using graph metadata's output-name-vs-position table. Multi-context coexistence per graph: N contexts against one graph share the session but not the input/output buffers — verify M14.7 (`a6e4d3a`) covers this shape at 16.5 execution. |
| 16.6 | ⏸ planned | Implement error / tensor marshaling helpers reused across 16.4 + 16.5. Error mapping table from 16.2.iv translated into `From<tvm::RuntimeError> for wasi::ErrorCode` (or the WIT-idiom equivalent for resource-shaped `error`). Tensor dtype mapping from 16.2.iii translated into shape-preserving copy between wasi:nn's `tensor { dimensions: tensor-dimensions, ty: tensor-type, data: tensor-data }` and `host:tvm-runtime`'s `tensor { shape, data: tensor-data }`. Coercion table: wasi:nn `FP32 ↔ FP32`, `FP16 ↔ FP16`, `U8 ↔ U8`, `I32 → I32` on outputs / `I32 → U32` on inputs where the loaded graph declares a U32 input (autodetected from graph metadata; VITS `tokens` case), `I64 ↔ I64`. wasi:nn `FP64` / `BF16` on inputs return `invalid-argument` (cognition never emits these dtypes). execution-target mapping from 16.2.v: `cpu` → base tvm-runtime-component; `gpu` → whichever WebGPU variant (hybrid or full) the composed satisfier was built against (per §5.5.c); `tpu` → `unsupported-operation`. Deliverable: adapter is functionally complete against a hand-invoked test driver (16.9 exercises composed shape). |
| 16.7 | ⏸ planned | Extend `scripts/compose-runtime.sh` for wasi:nn variants. Provider values gained: `--provider=wasi-nn-tvm` (base CPU variant), `--provider=wasi-nn-tvm-webgpu` (hybrid variant), `--provider=wasi-nn-tvm-webgpu-full` (full-GPU variant). Composition graph per variant: `wac plug` the wasi-nn-tvm-component onto the existing tvm-runtime-component variant, producing a composed artefact whose only outstanding import is wasi:nn (which the consumer imports) plus the browser:webgpu import (satisfied JS-side per M15). Verify: `wasm-tools component wit` on each composed artefact reports `import wasi:nn/*` at the surface (wait — since wasi:nn is the *export* of the satisfier and the consumer is what imports it; the composed artefact is *inflect + wasi-nn-tvm* wac-plugged together, so verify the *consumer-facing* artefact has wasi:nn resolved and only browser:webgpu open). Router (`web/src/runtime/speech.js`) unchanged — wasi:nn crosses no JS boundary. |
| 16.8 | ⏸ planned | JS router / harness path. **Expected: no changes.** wasi:nn is satisfied entirely within the wasm graph by the M16 satisfier + M15 tvm-runtime-component; JS only ever sees `browser:webgpu` (per M15.7c router). Verify via `wasm-tools component wit` sweep + a test-driver dry run that the browser lane doesn't try to route through a nonexistent wasi:nn-JS satisfier. If a change is needed, the shape is trivial: a comment update in `speech.js` documenting the wasi:nn provider variant, no functional edits. If a larger change is needed, that's a contingency-fire — see §5.3. |
| 16.9 | ⏸ planned | E2E smoke test + regression against hybrid MD5. New consumer crate `crates/wasi-nn-smoke-consumer/` (or similar; ~200 LoC Rust) importing wasi:nn and running the VITS pipeline: `graph::load(bundle-ref-envelope, custom-encoding, execution-target::gpu)` for each of encoder + decoder, `graph.init-execution-context` on each, `set-input`/`compute`/`get-output` chain over the M15 test-driver's phoneme-token input, audio bytes emitted, MD5 asserted. New test `web/test/adopt-wasi-nn-tvm.test.mjs` (parameterized across CPU / hybrid / full-GPU variants). Assertions: hybrid `md5=c6a70e9e...` and full `md5=371b01e8...` bit-stable 5/5 per variant. CPU variant baseline: match M13's `md5=475a8a59...`. **The wasi:nn adapter must be byte-transparent** — same audio in/out, same compute path, same WGSL, same dispatch order. Any drift is a regression to investigate before completion. |
| 16.10 | ⏸ planned | Perf bench row(s) in `docs/perf-ort-vs-tvm.md`. Sibling scripts: `scripts/bench-wasi-nn-tvm-webgpu.sh` + `scripts/bench-wasi-nn-tvm-webgpu-full.sh` (+ optional CPU). Additional row(s) under the M15 re-bench section, labelled `wasi-nn-tvm-webgpu-hybrid` etc. Expected: `inference_median_ms` within noise of M15's hybrid/full rows (the adapter adds set-input/get-output marshalling, no compute-path changes). Delta budget: ≤5% wall — anything larger is a marshalling-cost regression worth documenting. **Framing: this is what a wasi:nn boundary costs on top of the browser-WebGPU compute path.** Zero-cost is the target; any measured cost is real information for anyone else building a wasi:nn satisfier on wasm. |
| 16.11 | ⏸ planned | `docs/milestone-16-completion.md` in the shape of `milestone-15-completion.md`. Reconcile 16.1-16.10. Record: WASI-NN spec SHA pinned at 16.1; encoding-arm decision at 16.2 (A/B/C) and rationale; internal-seam decision (host:tvm-runtime vs tegmentum:ai/inference); mapping-table final shape (or scratch-file pointer); which §5 contingencies fired; MD5 verifications 5-run bit-stable per variant; perf delta vs. M15's re-bench numbers; wasi-nn-tvm-component wasm size. Cross-link the wasi-nn spec SHA + the M15 completion doc for the compute-path parentage. |

---

## 5. Contingencies and known risks

Enumerate the unknowns. Where M15 §5 hedged against interface-shape
drift + one-time migration bugs, M16 §5 hedges against spec
interpretation + a compile-first-vs-runtime-load impedance mismatch
at the heart of the encoding-arm question.

### 5.1 — Model-format friction (encoding-arm)

WASI-NN's `load(builder: list<graph-builder>, encoding, target)`
fundamentally assumes a runtime capable of graph-loading from bytes.
The `encoding` enum (verified at plan time against
`WebAssembly/wasi-nn@71320d9`) is `openvino | onnx | tensorflow |
pytorch | tensorflowlite | ggml | autodetect` — **closed, no `Other`
arm, no vendor-scoped extension mechanism**. The `list<graph-builder>`
shape (rather than a single `list<u8>`) exists because OpenVINO needs
IR + weights passed separately, not because encoding is extensible.

**TVM does not work like any of these encodings.** TVM's model
surface is compile-first: models arrive as pre-lowered Relax-IR
`.tar` artefacts produced offline by cognition's `tvm_compile.py`
pipeline (matches `inference-provider-tvm`'s M7 preopen contract).
Handing raw ONNX bytes to the TVM runtime is not a supported
operation at runtime; `tvm.relax.frontend.onnx.from_onnx(...)` is a
Python-level compile-time operation living outside the wasm boundary.

**The closed enum collapses the encoding-arm option space.** The plan
draft's original Option B ("`Other`" / private tag) is not on the
table — the spec doesn't offer it. Five options remain:

- **Option A: On-device ONNX→TVM lowering.** Compile
  `tvm.relax.frontend.onnx` + the Relax build pipeline into wasm and
  ship the compiler inside the satisfier. Would let M16 legitimately
  accept `onnx` bytes. **Scope: enormous** — TVM's compile pipeline
  pulls in LLVM (M13 explicitly did *not* ship LLVM inside wasm), the
  Relax frontend's Python codepaths, WGSL codegen, autotuning
  infrastructure. Multi-quarter, probably infeasible without upstream
  cooperation. Rejected for M16.

- **Option B: Repurpose the `onnx` encoding + co-located sidecar.**
  Consumers pass ONNX bytes as the first `graph-builder` element
  (honouring the wasi:nn contract from the consumer's perspective)
  plus a second element pointing at a co-located pre-compiled TVM
  `.tar`. Satisfier ignores or lightly validates the ONNX bytes;
  execution runs off the tar. **Wasi:nn-dishonest** — the encoding
  tag says `onnx` but the runtime doesn't actually consume the ONNX
  graph. Would collide with M17's real ONNX path (satisfying `onnx`
  encoding correctly). Rejected.

- **Option C: Repurpose the `autodetect` encoding.** `autodetect` is
  spec-defined as "the runtime picks how to interpret builders."
  Cognition's satisfier autodetecting "this is a TVM bundle envelope"
  is spec-lawful — the runtime *is* deciding. Consumers pass
  `autodetect` explicitly, plus a single `graph-builder` containing
  a cognition bundle envelope (JSON, ~50-100 bytes) whose payload
  identifies a pre-compiled `.tar` under the WASI preopen. Honest at
  the wasi:nn contract level: cognition's autodetect chose "TVM
  bundle," which is exactly what autodetect is for. **Recommended.**

- **Option D: Upstream a `precompiled` or `tvm` encoding arm before
  M16 ships.** Cleanest long-term but blocks M16 on WebAssembly CG
  cadence — the spec has been quiet ~15 months, so this could delay
  M16 by an unknown quarter-scale. **Rejected as blocker; retained
  as §7.4 follow-up once M16 ships evidence.**

- **Option E: Ship a cognition-forked wasi-nn WIT with an added
  arm.** Technically the wasi:nn shape a downstream consumer imports
  would then be *cognition's fork*, not upstream wasi:nn. **Would
  break the "first browser-side wasi:nn implementation" framing**
  because the WIT is no longer upstream wasi:nn. Rejected.

**Recommendation for M16: Option C (repurpose `autodetect`).** Ships
without waiting on upstream; spec-lawful; honest at the wasi:nn
contract level (the runtime *is* deciding — deciding "this is a TVM
bundle"). §7.4 promotes to a real `precompiled` / `tvm` arm upstream
once M16 has production track record.

**Consumer-facing consequence.** Downstream consumers of cognition's
wasi:nn satisfier who want cognition's WebGPU pipeline pass encoding
`autodetect` + a cognition bundle envelope. Consumers who want
standard-encoding support (`onnx` bytes → runtime-loaded graph) wait
on M17 (ORT-backed satisfier — ORT is runtime-graph-load-shaped
natively, eats ONNX bytes directly). Two wasi:nn satisfiers on
cognition's stack cover the two consumer patterns.

### 5.2 — Spec version pinning against WASI-NN churn

WASI-NN is Phase 2 in the WebAssembly CG. The interface has already
gone through multiple shape iterations (early witx era → wit era →
current shape). Even inside the current wit era, method signatures
and error-variant enumerations have moved. Pinning to a specific SHA
at 16.1 is critical.

**Contingency:** if a Phase 3 promotion happens mid-M16 or a
significant shape revision lands upstream, treat it exactly like the
M15 browser-wit-SHA situation — the pin *is* the WIT cognition ships
against, upstream churn is upstream's problem until we choose to bump.
Bumps land explicitly, one at a time, recorded in a milestone doc.
The completion doc records the SHA the milestone landed on.

### 5.3 — Async model translation

WASI-NN's `compute()` is sync in the current WIT shape — it returns
`result<_, error-code>` synchronously. TVM's WebGPU dispatch is
JSPI-async (Promise-returning at the JS boundary). The M15 stack
already handles this: `browser:webgpu` declares async surfaces as
sync WIT and JSPI-suspends inside the JS glue. The wasi:nn satisfier
inherits that discipline transitively — the WebGPU async doesn't leak
past the tvm-runtime-component boundary, so wasi:nn's sync `compute`
just works.

**Contingency:** if the WASI-NN spec revs to an async `compute` shape
during M16 execution, the satisfier grows an async guard that becomes
mechanically simpler (no bridging needed). If it doesn't rev, the
sync-in-wasi:nn / async-in-webgpu translation is already handled by
the M15 JSPI plumbing. Neither direction blocks.

### 5.4 — Multi-graph coexistence

M14.7 fixed the case where multiple loaded models (encoder + decoder)
coexist under one composed runtime (fork commit `a6e4d3a` — per-load
`_lib` proxy). The wasi:nn satisfier's contract naturally allows
multiple `graph::load` calls in one process — the graph→session
mapping needs to preserve that.

**Design:** the satisfier's `graph` resource owns a `session` handle
plus its metadata; N `graph::load` calls produce N sessions under the
composed tvm-runtime-component; the fork's per-load `_lib` proxy
ensures the sessions don't stomp each other's system-library edges.
**Contingency:** if the wasi:nn usage pattern (e.g. simultaneous
init-execution-context on multiple graphs) surfaces a new coexistence
edge, fix at the fork level (per M15 precedent) and re-run. Do not
degrade the satisfier to single-graph — that would break wasi:nn
conformance.

### 5.5 — `execution-target` semantics

WASI-NN's `execution-target::{cpu, gpu, tpu}` is coarse. Cognition
maps to hybrid (encoder-on-CPU + decoder-on-WebGPU) + full (both on
WebGPU) — a finer distinction wasi:nn doesn't express. Options:

- **5.5.a: `Gpu` → hybrid only.** Rationale: hybrid was M14's
  primary variant; full-GPU is a follow-on that added no correctness
  and marginal perf. wasi:nn consumers get the mainline shape.
- **5.5.b: `Gpu` → full-GPU.** Rationale: "GPU means GPU"; if
  wasi:nn consumers ask for GPU they expect GPU-only dispatch, not
  a heterogeneous split. Matches semantic honesty.
- **5.5.c: `Gpu` → hybrid; separate satisfier variant for
  full-GPU.** Ship the two composed satisfier artefacts:
  `wasi-nn-tvm-component-webgpu.wasm` (hybrid) +
  `wasi-nn-tvm-component-webgpu-full.wasm` (full). Consumer picks by
  composition choice; wasi:nn `Gpu` tag maps to "whichever the
  composed satisfier was built for."

**Recommendation: 5.5.c.** Preserves cognition's shipped variant set,
lets consumers pick, doesn't force the wasi:nn abstraction to grow a
finer-grained enum. Reject `Tpu` in both variants with
`unsupported-operation` + message.

### 5.6 — Adapter crate placement

Two shapes are viable for where the wasi:nn adapter code lives:

- **5.6.a: New crate `crates/wasi-nn-tvm-component/`.** Single
  responsibility, follows the existing `inference-provider-tvm`
  physical-layout pattern, doesn't bloat `tvm-runtime-component`.
  Composition is a `wac plug` two-step. **Recommended.**
- **5.6.b: Additional exported world from
  `tvm-runtime-component`.** Reuses the crate's existing linkage,
  fewer moving parts at composition, but grows a crate that's already
  doing the C-runtime + accelerator linkage work.

**Recommendation: 5.6.a.** Cleaner separation; the wasi-nn adapter
is pure Rust logic (no C linkage, no accelerator code), so growing
it inside `tvm-runtime-component` adds the wrong kind of complexity.

### 5.7 — Encoding envelope format

Under 16.2.i's Option C recommendation, the `autodetect`-encoded
`graph-builder` payload is a cognition bundle envelope. Format
options:

- **JSON** — human-readable, easy to author by hand, aligns with
  cognition's `graph-io.json` / `config.json` / manifest sidecar
  discipline. **Recommended.**
- **CBOR** — compact, binary, WASI-friendly. Overkill for a small
  bundle-ref envelope.
- **Custom binary tag + length-prefixed fields** — smallest wire
  format, opaque to tools. Rejected.

**Recommendation: JSON.** ~50-100 bytes per envelope; parseable by
`serde_json` which is already in the workspace; consumers can
hand-author. Envelope schema pinned at 16.4 (see the row for
v1-vs-additive guidance). First-cut shape:
`{"tvm-bundle-ref": {"tar-path": "encoder.tar", "graph-name":
"encoder"}}` with a future additive `{"tvm-bundle-inline": {...}}`
variant for the in-memory case (§5.8).

### 5.8 — WASI preopen coupling

`inference-provider-tvm` reads model bytes off a WASI preopen (default
`/models`, overridable via `INFLECT_MODEL_DIR`). The wasi:nn satisfier
inherits that assumption if it consumes the compiled `.tar` from disk.
This is the ADR-0004 §Layer-1 no-filesystem-coupling rule bent, same
way `inference-provider-tvm` already bends it — but wasi:nn consumers
expect `graph::load(bytes, ...)` to be self-contained (the bytes
argument is authoritative).

**Contingency:** the encoding-B envelope carries a bundle-ref, and the
satisfier resolves it against the preopen. If a consumer wants pure
in-memory bundle handoff, the envelope grows a "bytes-inline" variant
that carries the tar bytes directly — decode + hand off to
`session::load` without preopen touch. Design the envelope schema at
16.4 with the inline variant in mind so it's additive later; ship v1
with bundle-ref only.

### 5.9 — Router-slot enumeration divergence (déjà-vu from M15.7c)

wasi:nn is satisfied inside the wasm graph — the JS router sees zero
new function slots because the wasi:nn boundary is intra-wasm. **This
contingency should not fire.** Recorded here so 16.8's verification
can be trivial: `wasm-tools component wit` on the composed transpiled
artefact should show *no* wasi:nn imports outside the resolved-inside-
wac scope.

If it does fire — e.g. the wac composition somehow leaks the wasi:nn
import to the outermost surface — that's a diagnostic emergency; stop
and investigate at 16.7 before proceeding.

### 5.10 — wit-parser resolve collisions

Cognition's WIT graph pulls in browser-wit + host-onnx-runtime +
host-tvm-runtime + wasi-nn (new at M16) + all the wasi:* transitive
deps. Version resolution might collide (e.g. wasmos ships a
`wasi:*` version that conflicts with the one wasi:nn transitively
requires).

**Contingency:** fresh `wasm-tools component wit` resolve at 16.1
detects this early. If it collides, either bump the transitive dep
to align or negotiate a shared pin across the org. Matches M15.1's
same-shape contingency; low likelihood based on M15's clean resolve.

### 5.11 — Downstream `wasi:nn` transitive deps

wasi:nn's WIT may `use` types from other wasi:* interfaces
(`wasi:io/error`, `wasi:io/streams`, `wasi:clocks/wall-clock`? —
verify at 16.1). If so, those transitive interfaces need vendoring
alongside wasi:nn under `wit-packages/wasi-nn/` (or resolved from an
already-vendored source).

**Contingency:** part of 16.1's byte-copy step is a transitive-dep
walk; if wasi:nn only depends on `wasi:io/error`, and that's already
present in cognition's WIT set (M7 shipped a lot of wasi:*), no
additional vendoring. If new interfaces surface, vendor them same-
shape.

### 5.12 — Naming collisions with sister repos

Sister repos in `~/git/`:
- `~/git/onnxruntime-wasm` — plans to ship an ORT-backed wasi:nn
  satisfier (M17-candidate; see §7.1).
- `~/git/wonnx-wasm` — already-shipping Rust-native ONNX inference
  as wasm component (§7.2).
- `~/git/wgpu-wasm` — WebGPU WIT interfaces used by host, sister to
  browser-wit.

None of these directly clash with M16's crate name
(`wasi-nn-tvm-component` is unambiguous). Recorded so future
milestones can namespace consistently: `wasi-nn-tvm-component`,
`wasi-nn-ort-component`, `wasi-nn-wonnx-component`.

### 5.13 — Surprise noted during planning

The current WASI-NN spec's `execution-target` is *not* passed at
`compute()` time — it's fixed at `graph::load` time. Rebinding the
same graph to a different target requires reloading. This is fine for
cognition's shape (per-variant composition anyway), but recorded so a
future consumer doesn't try to hot-swap targets on a live graph and
surprise themselves.

---

## 6. Cross-references

- [`docs/milestone-14-plan.md`](milestone-14-plan.md) — the WebGPU
  compute path M16 lifts to the standard interface.
- [`docs/milestone-14-completion.md`](milestone-14-completion.md) —
  the composed-pipeline correctness+perf gates M16 reproduces
  byte-for-byte at the wasi:nn boundary.
- [`docs/milestone-15-plan.md`](milestone-15-plan.md) — the WebGPU
  WIT rehoming M16 inherits; §7 follow-ups gestured at this
  direction.
- [`docs/milestone-15-completion.md`](milestone-15-completion.md) —
  the migration pattern M16 mimics (byte-copy vendor, mapping-table
  reference, mechanical execution).
- [`docs/milestone-15-api-mapping.md`](milestone-15-api-mapping.md)
  — the 415-line reference-doc shape M16.2 mirrors.
- [`docs/architecture.md`](architecture.md) Part II §6/§7/§20 — the
  compute-target end-game M14/M15/M16 collectively execute.
- [ADR-0004 — host:compute layered targets](adr/0004-host-compute-targets.md)
  — the wager M14/M15 settled; M16 adds a Layer-3 (standard-
  interface consumer surface) atop the Layer-1 (`host:tvm-runtime`)
  + Layer-2 (`tegmentum:ai/inference`) already in place.
- [`docs/host-tvm-runtime-plan.md`](host-tvm-runtime-plan.md) — the
  Layer-1 TVM primitive M16's satisfier internally consumes.
- [`docs/perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) — the perf table
  M16.10 extends with the wasi:nn boundary row(s).
- [`wit-packages/browser-webgpu/README.md`](../wit-packages/browser-webgpu/README.md)
  — the vendor-README shape M16.1 mirrors for `wit-packages/wasi-nn/`.
- [`crates/tvm-runtime-component/`](../crates/tvm-runtime-component/)
  — the compute-path crate M16's satisfier composes with.
- [`crates/inference-provider-tvm/`](../crates/inference-provider-tvm/)
  — the sibling adapter crate M16's `crates/wasi-nn-tvm-component/`
  physical-layout-mirrors.
- **WASI-NN spec**:
  [`WebAssembly/wasi-nn`](https://github.com/WebAssembly/wasi-nn)
  (authoritative — verify at 16.1) and
  [`bytecodealliance/wasi-nn`](https://github.com/bytecodealliance/wasi-nn)
  (BA-maintained tooling repo; may or may not be the WIT source of
  truth — verify).
- **Upstream WASI-NN implementations for reference**: wasmtime's
  `wasi-nn` crate at
  [`bytecodealliance/wasmtime/crates/wasi-nn`](https://github.com/bytecodealliance/wasmtime/tree/main/crates/wasi-nn)
  — OpenVINO / ONNX-Runtime / PyTorch / TensorFlow-Lite backends. All
  host-linked native libraries; **none of them run in-browser**. M16
  cross-references these for interface-shape-matching purposes only.
- **Sister repos (`~/git/`)**:
  - [`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`](../../onnxruntime-wasm/IMPLEMENTATION_PLAN.md)
    — M17-candidate: ORT-backed wasi:nn satisfier (629-line plan doc,
    Phases 1-6). Would be the second browser-side wasi:nn
    implementation; §7.1 details.
  - [`~/git/wonnx-wasm/README.md`](../../wonnx-wasm/README.md) —
    Rust-native ONNX inference as wasm component; already shipping.
    Third potential wasi:nn satisfier candidate; §7.2 details.
  - [`~/git/wgpu-wasm/`](../../wgpu-wasm/) — WebGPU WIT interfaces,
    sister to browser-wit. Cross-referenced in case M16.1's WASI-NN
    interface `use`s wasi-webgpu types (unlikely per current spec,
    but verify at 16.1).
- [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit)
  — the shared cross-org WIT-adoption pattern M16's vendoring mimics
  for wasi:nn.

---

## 7. Roadmap / follow-ups

Ordered by impact on the wasi:nn ecosystem story cognition is
starting.

### 7.1 — M17 candidate: ORT-backed `wasi:nn` satisfier

**The natural second implementation.** Detailed 629-line plan lives
at
[`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`](../../onnxruntime-wasm/IMPLEMENTATION_PLAN.md)
(Phases 1-6: P1 Research & Validation 1-2 wk, P2 EP Skeleton 2-3 wk,
P3 Core Operators 4-6 wk, P4 WIT Integration 2-3 wk, P5 Testing &
Validation 2-3 wk, P6 Optimization ongoing). Would compile
Microsoft's ONNX Runtime to `wasm32-wasip2` with a custom
WASI-WebGPU Execution Provider, and ship as a wasm component.

**Note the M17 framing lift.** The onnxruntime-wasm plan as it stands
today imports `component:wgpu/*` (wgpu-wasm's WIT surface) *not*
`wasi:nn` — the plan is about ORT-through-WebGPU, not
standardized-inference-surface. M17 as a *wasi:nn* satisfier is an
**additional adapter layer** on top of the shipped ORT-in-wasm
runtime: wrap the ORT session API in a `wasi:nn` adapter component,
similar to how M16 wraps `host:tvm-runtime` in a `wasi:nn` adapter.
The onnxruntime-wasm plan lands the ORT-in-wasm runtime; a small
successor lands the wasi:nn adapter on top.

**Value:**

- **Validates the wasi:nn abstraction has real cross-backend
  portability at cognition's scale.** Two independent satisfiers
  behind one interface prove the interface is not a
  TVM-implementation-detail leak. Consumers pick TVM vs ORT backend
  by composition choice; source code stays identical.
- **ORT is runtime-graph-load-shaped natively** — eats ONNX bytes
  directly, no compile-first friction. The ORT-backed satisfier
  ships without needing M16's `autodetect`-repurposing workaround:
  `load(onnx-bytes, onnx, gpu)` just works. Cognition's compile-
  first surface stays for the TVM-optimization story; ORT surface
  handles ecosystem-standard ONNX flows.
- **Two WebGPU-in-wasm runtimes at cognition's disposal** — TVM's
  aggressive kernel-fusion vs. ORT's engineering polish; consumers
  choose per workload.

Scope estimate: 3-4 months for the ORT-in-wasm runtime per the linked
plan + a smaller successor (1-2 weeks) for the wasi:nn adapter atop
it. Prerequisite is M16 landing (proves the wasi:nn interface at
cognition, gives the ORT+wasi:nn adapter a reference implementation
to match).

### 7.2 — `wonnx-wasm` as third wasi:nn satisfier candidate

[`~/git/wonnx-wasm/`](../../wonnx-wasm/) — Rust-native ONNX inference
wrapped as a wasm component (`wonnx_component.wasm`, ~49KB core /
3.1M variant) using `wonnx-core` + `wgpu`. **COMPLETE as of
2025-11-12** per its `COMPLETION_SUMMARY.md`; ships four deployment
options (Wasmtime host, jco/JS, browser, standalone). Currently uses
`NativeWebGpu` backend (wgpu crate compiled for target); an
`ImportedWebGpu` backend (component-imported WebGPU, symmetric to
cognition's `browser:webgpu` import shape) is in progress.

**Exports its own surface** — `component:wonnx/wonnx-session@0.1.0`,
not wasi:nn. Retrofitting to a wasi:nn satisfier is the same shape as
M17's adapter layer: wrap the shipped session API in a wasi:nn
adapter component. Smaller scope than ORT (already wasm-component-
shaped, already Rust-native, already WebGPU-accelerated) — a
weeks-scale successor once ImportedWebGpu backend lands.

**Different tradeoffs from TVM or ORT:**

- Rust-native — no C++/dawn/emscripten baggage.
- `wonnx` is smaller than ORT (targets ~5-10 MB vs ~50+ MB), matters
  for browser distribution.
- Less op coverage than either TVM or ORT — VITS-scale workloads
  probably fine, larger models unpredictable.

Tag as a §7 candidate; scope is smaller than 7.1 but value is also
smaller (a third implementation of the same shape). Prioritize behind
7.1 unless a specific consumer emerges asking for it.

### 7.3 — WebNN-bridge `wasi:nn` satisfier

The **`browser-native`** direction. If browser WebNN maturity
crosses a threshold — currently Chrome/Edge behind flags only, no
Firefox/Safari story — a fourth satisfier could bridge wasi:nn calls
to `navigator.ml.*` (Web Neural Network API). Would give browsers
access to platform-native accelerators (ANE on Apple silicon, NPUs on
Windows AI PCs, etc.) without shipping a TVM/ORT-sized wasm blob.

**Currently blocked on browser maturity.** Chrome enabled WebNN
behind a flag in 2023; Edge similar; Firefox/Safari have no shipping
implementation. Revisit annually. Would fit into cognition's
established pattern (wasm satisfier for `wasi:nn`, browser-JS glue
for the async surface) once viable.

### 7.4 — Upstream: propose WASI-NN spec extension for compile-first backends

If M16.2's Option B (private custom-encoding tag) lands stably and
ships a real production workload, the case for a standardized
`Tvm` or `PrecompiledArtifact` encoding arm becomes real. File an
issue against
[`WebAssembly/wasi-nn`](https://github.com/WebAssembly/wasi-nn)
pointing at cognition's implementation as evidence — "compile-first
inference runtimes are a real class; the encoding enum should
extend to cover them without forcing everyone into `Other`."

Non-urgent; the private-tag path (B.3) works today. Land after M16
has 3-6 months of production data on the shape.

### 7.5 — Migrate cognition's own inflect-component onto wasi:nn

M16 explicitly does *not* migrate `inflect-component` off
`tegmentum:ai/inference` onto wasi:nn (§1 non-goal). But once the
wasi:nn satisfier is shipping and stable, that migration becomes a
natural per-workload decision: does the tegmentum-specific portable
capability keep pulling its weight, or does wasi:nn cover enough?
`tegmentum:ai/inference` owns bundle-shape autodetect + metadata
sidecars + shape-generality reconciliation that wasi:nn doesn't
express, so the migration is not free — some of that logic would
move into the satisfier, some into the consumer. Post-M16 per-workload
decision.

### 7.6 — Cross-org wasi:nn adoption

Once the satisfier ships, publicize the pattern: browser-side
wasi:nn is not a native-runtime-only interface any more; wasm
components can satisfy it against WebGPU via the M14/M15/M16 shape.
Blog post, WebAssembly CG note, potentially a
[Bytecode Alliance](https://bytecodealliance.org/) presentation.
The point is not cognition-marketing; the point is that the
ecosystem has been assuming wasi:nn is host-runtime territory and
that assumption is retirable.

Post-M16 activity. Not a milestone in its own right.

---

## 8. Reference

- [`docs/architecture.md`](architecture.md) Part I §11 — the
  semantic-abstraction invariant M16 preserves.
- [`docs/architecture.md`](architecture.md) Part II §6/§7/§20 — the
  compute-target end-game.
- [`docs/milestone-13-plan.md`](milestone-13-plan.md) — the CPU port
  M14/M15/M16 all build on.
- [`docs/milestone-13-completion.md`](milestone-13-completion.md) —
  the CPU-only baseline MD5 `475a8a5908995924d26d1555d9fb8e74`
  wasi:nn's CPU variant reproduces at 16.9.
- [`docs/milestone-14-plan.md`](milestone-14-plan.md) — the WebGPU
  compute path M16 rides atop.
- [`docs/milestone-15-plan.md`](milestone-15-plan.md) — the
  browser-wit migration whose pattern M16 mimics for wasi:nn.
- [`docs/perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) — the perf table
  M16.10 extends.
- [`crates/tvm-runtime-component/`](../crates/tvm-runtime-component/)
  — the compute-path crate M16 composes onto.
- [`crates/inference-provider-tvm/`](../crates/inference-provider-tvm/)
  — the sibling-shape adapter M16's new crate physical-layout-
  mirrors.
- [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit)
  — the shared cross-org WIT-vendoring pattern M16 inherits.
- [`WebAssembly/wasi-nn`](https://github.com/WebAssembly/wasi-nn) —
  the spec repo M16.1 pins.
- [`bytecodealliance/wasmtime` `crates/wasi-nn/`](https://github.com/bytecodealliance/wasmtime/tree/main/crates/wasi-nn)
  — upstream reference-implementation set (all host-linked; M16 is
  the first in-wasm sibling).
- [`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`](../../onnxruntime-wasm/IMPLEMENTATION_PLAN.md)
  — M17-candidate ORT-backed wasi:nn satisfier plan.
- [`~/git/wonnx-wasm/`](../../wonnx-wasm/) — third-satisfier
  candidate; already-shipping Rust-native ONNX-in-wasm.
- [`~/git/wgpu-wasm/`](../../wgpu-wasm/) — WebGPU WIT sister repo;
  cross-linked in case wasi:nn transitively `use`s wasi-webgpu types.
