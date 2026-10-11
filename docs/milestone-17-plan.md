# Milestone 17 — Second `wasi:nn` satisfier (ORT-backed)

Scope: ship a second `wasi:nn` satisfier as a wasm component, sibling
to M16's `wasi-nn-tvm-component`, backed by the ORT-wasm runtime
component produced upstream at
[`~/git/onnxruntime-wasm`](../../onnxruntime-wasm/). Where M16 wrapped
`host:tvm-runtime` in a `wasi:nn` adapter to validate cognition's
compute path against the standard interface, M17 wraps ORT-in-wasm in
the same shape — proving `wasi:nn` has real cross-backend portability
at cognition's scale. Consumers pick backend by composition; source
code stays identical. Same `wasi:nn@0.2.0-rc-2024-10-28` pin as M16.

**Cognition's M17 is consumer-side.** The heavy lifting happens
upstream in `~/git/onnxruntime-wasm/` — Phases 1-6 of its
`IMPLEMENTATION_PLAN.md` (3-4 months per the linked timeline) build
ORT for `wasm32-wasip2` with a custom `browser:webgpu@0.8.0` Execution
Provider and ship it as a wasm component. Cognition consumes the
result: vendor the ORT-wasm artifact, author a small satisfier crate
that wraps its API in `wasi:nn`, extend `compose-runtime.sh` with the
new provider variant, run regression + perf bench, land completion
doc. Estimated ~2-4 weeks active cognition-side integration once the
producer-side artifact stabilizes at ORT-wasm Phase 5.

This is a plan, not the work itself. Reads on top of
[`milestone-16-plan.md`](milestone-16-plan.md) (the M16 pattern the
satisfier mirrors — vendor + mapping table + adapter crate + compose
+ smoke + bench + doc),
[`milestone-16-completion.md`](milestone-16-completion.md) §7.1 (the
follow-up that recommended this milestone), and
[`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`](../../onnxruntime-wasm/IMPLEMENTATION_PLAN.md)
(the producer-side plan; commit `e3d0629` aligned it to
`browser:webgpu@0.8.0` per M15 direction).

Same discipline as M16: opinionated defaults, open questions flagged,
deliberate compression pressure. M17 has more producer-side
uncertainty than M16 (onnxruntime-wasm's shipping shape isn't final
at plan time), fewer cognition-side unknowns (M16 established the
satisfier pattern; M17 executes it against a different backend). Risk
sources enumerated in §5.

---

## 0. Motivation and framing

M16 shipped the first browser-side `wasi:nn` implementation — a
satisfier component that wraps cognition's TVM+WebGPU compute path in
the standard interface. The wager was clean: consumers stop speaking
cognition's vocabulary (`tegmentum:ai/inference`, `host:tvm-runtime`)
and speak `wasi:nn`, the interface every non-cognition wasm-ML
consumer already imports.

One satisfier proves the interface **shape** works. **Two independent
satisfiers behind one interface prove the interface has real
cross-backend portability** — that `wasi:nn` isn't quietly leaking
TVM implementation details, and that consumer code compiled against
`wasi:nn` genuinely swaps backends by composition choice rather than
by editing imports. M16's completion doc §7.1 named this as the
natural M17 candidate.

Post-composition shape:

```
consumer wasm  →  wasi:nn/{graph, inference, tensor, errors}@0.2.0-rc-2024-10-28
                       ↓  (satisfied by ONE of)
       wasi-nn-tvm-component.wasm       ← M16 (TVM path)
                          OR
       wasi-nn-ort-component.wasm       ← M17 (ORT path)
                       ↓  (each internally imports)
              its runtime component + browser:webgpu/gpu@0.9.0
                       ↓
              JS satisfier  (unchanged from M15)
```

Consumers see nothing but `wasi:nn`. The M17 satisfier is additive;
M16's continues to ship untouched.

**ORT is runtime-graph-load-shaped natively.** It eats ONNX bytes
directly, no compile-first friction. M16 had to repurpose
`autodetect` + a cognition bundle envelope because TVM is compile-
first (`graph::load` accepts pre-lowered Relax-IR `.tar` artifacts
produced offline). M17 uses the spec-native `onnx` encoding arm:
`load(onnx-bytes, onnx, gpu)` just works. That difference is the
value — cognition's compile-first surface stays for the
TVM-optimization story; ORT surface handles ecosystem-standard ONNX
flows.

**Two WebGPU-in-wasm runtimes at cognition's disposal**: TVM's
aggressive kernel-fusion + Relax-IR lowering vs. ORT's engineering
polish + massive op coverage. Consumers pick per workload.

Cross-links:
[ADR-0004 (host:compute layered targets)](adr/0004-host-compute-targets.md),
[`docs/architecture.md`](architecture.md) Part II §6/§7/§20,
[`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit),
[WebAssembly/wasi-nn@71320d9](https://github.com/WebAssembly/wasi-nn/tree/71320d95b8c6d43f9af7f44e18b1839db85d89b4)
— same pin as M16,
[`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`](../../onnxruntime-wasm/IMPLEMENTATION_PLAN.md)
— the producer-side plan cognition consumes.

---

## 1. Non-goals

Explicit. If any of these looks like an M17 deliverable, that's scope
creep to push back on.

- **Not implementing ORT-wasm itself.** That's the entire scope of
  the `~/git/onnxruntime-wasm/` repo — compiling Microsoft's ONNX
  Runtime to `wasm32-wasip2` with a custom `browser:webgpu@0.8.0`
  Execution Provider. Its `IMPLEMENTATION_PLAN.md` covers Phases 1-6
  (research + EP skeleton + core operators + WIT integration + testing
  + optimization) over 11-17 weeks. Cognition consumes the shipped
  artifact; it does not co-author the runtime.

- **Not tracking onnxruntime-wasm's Phase 1-4 work in cognition.**
  Producer-side execution is out of scope. Cognition's M17 fires when
  onnxruntime-wasm reaches Phase 5 (Testing & Validation) with a
  stable artifact shape. Until then, cognition's M17 sub-tasks stay
  ⏸ planned. Producer-side milestones and their progress live in
  their repo.

- **Not deprecating M16's TVM-backed satisfier.** Both `wasi-nn-tvm-
  component` and `wasi-nn-ort-component` coexist as first-class
  siblings. Consumers pick by composition. Deprecation, if it ever
  happens, is a separate future decision informed by adoption; M17 is
  strictly additive.

- **Not implementing new `wasi:nn` spec arms.** Same pin as M16
  (`WebAssembly/wasi-nn@71320d9`, package `wasi:nn@0.2.0-rc-2024-10-28`).
  Same encoding-arm decisions (except that M17 satisfies `onnx`
  natively and does *not* repurpose `autodetect`). Same
  `tensor-type` enum. Same `execution-target` mapping. Same
  `error-code` variants. If any of these need to change, that's a
  separate plan.

- **Not shipping a wasi:nn consumer wired into inflect-component.**
  Same non-goal as M16 §1 — M17 delivers the *provider* (the ORT-
  backed satisfier), with a small smoke consumer to prove the seam.
  Migrating `inflect-component` (or Detect/Embed/Embed-e5) off
  `tegmentum:ai/inference` onto `wasi:nn` remains a per-workload
  post-M17 decision, unchanged from M16 §7.7.

- **Not implementing WASI-NN's `Tensorflow`, `PyTorch`, `Openvino`,
  or `TensorflowLite` encoding arms.** ORT can consume some of these
  formats via converters, but M17 exposes only the `onnx` arm —
  ORT's native format. Other arms return `unsupported-operation`
  with a message pointing at cognition's ONNX-native contract. Future
  frontend adapters could grow into §7 candidates.

- **Not implementing `execution-target::tpu`.** Cognition has no TPU
  pipeline. Same M16 decision: return `unsupported-operation`.

- **Not refactoring the wasi:nn adapter code out of `wasi-nn-tvm-
  component` into a shared crate as a precondition.** §5.6 discusses
  whether to duplicate M16's adapter shell inside `wasi-nn-ort-
  component` or extract a shared `wasi-nn-adapter-common` crate; the
  recommended path is duplicate first, refactor at §7.2 once both
  satisfiers have stabilized. Extraction is not a blocking dep.

- **Not upstreaming spec extensions.** M16 §7.4 candidate stays as a
  §7 candidate. If M17 surfaces a new spec-shape rough edge, note it
  and defer.

---

## 2. Definition of done

Milestone 17 is done when all of the following hold. Eight gates
mirroring M16's numbered-gate style; three fewer than M16 because the
mapping table + `autodetect` design work don't repeat (M16 established
the pattern; M17's ORT-native `onnx` path is simpler at the encoding
seam).

1. **onnxruntime-wasm hand-off gate cleared.** Upstream ships an
   ORT-in-wasm artifact stable enough to consume. Minimum bar: the
   producer-side repo reports Phase 5 (Testing & Validation) complete
   per its `IMPLEMENTATION_PLAN.md`, and the shipped artifact is
   either (a) a wasm component exporting `wasi:nn` directly — in which
   case cognition's M17 collapses to composition + regression, or
   (b) a wasm component exporting ORT-native session API — in which
   case cognition owns the `wasi:nn` adapter layer. §5.1 enumerates
   the branches; 17.1 records which one lands. Same wit-bindgen 0.44+
   dialect discipline as M16.9.1/16.9.3 (cross-component resource-
   crossing bug class M16 already fixed at the wasm-cm layer).

2. **ORT-wasm artifact vendored into cognition.** Mechanism decided
   at 17.2 (submodule pinned to onnxruntime-wasm commit, byte-copied
   artifact under a new `wit-packages/host-onnx-runtime-wasm/` or
   similar, or git dependency — matching whichever pattern the
   producer-side plan lands with). README records the pin. Fresh
   `wasm-tools component wit wit/` resolves cleanly across the full
   cognition WIT tree with both wasi:nn (M16) and the new ORT surface
   present. No transitive-dep collision with existing wasi:* pins.

3. **New crate `crates/wasi-nn-ort-component/`.** Exports the same
   four `wasi:nn` interfaces as M16 (`tensor`, `graph`, `inference`,
   `errors` under `wasi:nn/`) with the same mirror-world shape
   (`import` flipped to `export`). Imports either wasi:nn directly
   (if 17.1 branch (a)) or the ORT-wasm runtime surface (if 17.1
   branch (b)). Ships a `wasmos-provider-manifest` custom section
   matching sibling providers per ADR-0001 pattern. `cargo component
   build`: OK. `wasm-tools validate`: OK. Physical-layout mirrors
   `crates/wasi-nn-tvm-component/` per §5.6.

4. **`graph::load` accepts `onnx` encoding natively.** Where M16
   repurposed `autodetect` + a cognition bundle envelope because TVM
   is compile-first, M17 satisfies wasi:nn's `onnx` arm as spec-
   native: `load(onnx-bytes, onnx, gpu)` hands bytes to ORT-wasm's
   session-load path directly. `autodetect` may also succeed (peek
   the first bytes, dispatch to the ONNX path — deferred to 17.5).
   All other encoding arms (`tensorflow`, `pytorch`, `openvino`,
   `tensorflowlite`, `ggml`) reject with `unsupported-operation` +
   per-arm message. Multi-element `graph-builder` lists reject with
   `invalid-argument` (ORT accepts a single blob per model, same as
   M16's shape). `load-by-name` → `not-found`.

5. **`graph.init-execution-context` + `graph-execution-context.compute`
   wired end-to-end via ORT.** Same wasi:nn single-call shape as M16:
   `compute(inputs: list<named-tensor>) -> result<list<named-tensor>,
   error>`. Adapter marshals wasi:nn `tensor` (dimensions + tensor-
   type + data) into ORT's tensor shape, invokes ORT's session run,
   marshals outputs back to `named-tensor` via ORT's output-name
   metadata (ORT tracks input/output names natively — unlike TVM
   where cognition parsed `graph-io.json` sidecars). Sync-in-WIT +
   async-in-WebGPU translation transparent — JSPI suspension lives
   inside the ORT-wasm runtime's `browser:webgpu` boundary the M15
   stack established.

6. **`compose-runtime.sh --provider=wasi-nn-ort-webgpu` produces
   bit-clean artifacts.** New provider variant sibling to M16's
   `--provider=wasi-nn-tvm-{webgpu,webgpu-full}`. Per-variant
   composition graph mirrors M16's shape: step 1 satisfies the M17
   satisfier's ORT-wasm import with the shipped ORT-wasm runtime
   component; step 2 threads through the standard wasi-shim +
   wasmcm-transpile pipeline. Resulting `inflect.adopt.wasi-nn-ort-
   webgpu.wasm` publishes `wasi:nn/*` at the outermost surface;
   browser:webgpu is the outstanding JS-side import (unchanged from
   M15/M16). JS router path stays unchanged (wasi:nn is intra-wasm).

7. **E2E smoke test + regression against a comparable workload.**
   New consumer crate (or the existing `wasi-nn-vits-smoke` reused if
   its ONNX-shaped variant fits — see §5.3 for the model-availability
   contingency). Loads a small ONNX model via `graph::load` on the
   ORT-backed satisfier, inits execution context, computes,
   deterministic output byte-check. Must be **byte-transparent
   through the wasi:nn adapter** — the wasi:nn seam does not alter
   ORT's output. Bit-stable 5/5. Adapter cross-check against M16:
   ideally the *same wasi:nn consumer source* runs against both the
   TVM and ORT satisfiers with only a composition change, producing
   comparable outputs (the ultimate proof the interface is not a
   backend-implementation-detail leak). If a shared VITS-equivalent
   ONNX model isn't feasible, ship an ORT-native smoke and defer the
   cross-backend smoke to §7.4.

8. **Perf bench recorded.** `scripts/bench-wasi-nn-ort-webgpu.sh`
   sibling to M16's `bench-wasi-nn-tvm-webgpu.sh`. Additional row(s)
   in `docs/perf-ort-vs-tvm.md` for the ORT boundary shape.
   **Expected shape**: within a factor of 2-3× of M16's wasi-nn-tvm-
   webgpu rows on comparable workload (ORT has more mature kernels
   but pays the same wasm-interpreter loop cost; not dramatically
   different at wasm scale). The perf-doc's whole point is
   ORT-vs-TVM comparability; M17 closes that comparison end-to-end
   through the same `wasi:nn` boundary.

9. **A completion doc `docs/milestone-17-completion.md`.**
   Reconciles plan vs. actual sub-task-by-sub-task in the shape of
   `milestone-16-completion.md`. Records: onnxruntime-wasm SHA
   pinned at 17.2 and its shipping shape (17.1 branch), whether the
   wasi:nn adapter layer landed as a new crate (17.4) or as
   configuration on top of an already-wasi:nn-exporting ORT-wasm,
   which contingencies (§5) fired, cross-backend smoke result vs.
   M16 baseline (if achievable), perf-doc delta vs. M16 wasi-nn-tvm
   rows.

**Non-goals for Milestone 17:** see §1. Not restated here.

---

## 3. Success and failure conditions

### Success

M17 succeeds cleanly when 17.1-17.9 all land ✅. The cross-backend
consumer-portability claim is proven end-to-end: at least one wasi:nn
consumer source composed against both the TVM satisfier and the ORT
satisfier produces the workload's output correctly on each. Time
budget target: **~2-4 weeks focused agent time** once onnxruntime-
wasm reaches Phase 5 — narrower than M16 because the pattern is
established; wider than M15 because the vendor gate (17.1) has
producer-shape uncertainty that only resolves at hand-off. Signaling
successful landing is a one-commit `docs(milestone-17): completion`
+ a `docs/milestone-17-completion.md` sibling to M16's.

### Partial success

If onnxruntime-wasm ships branch (a) (ORT-wasm exports wasi:nn
directly), M17 collapses to composition + regression — cognition's
adapter crate becomes near-empty (a manifest holder for the compose
step). That's success at reduced scope; the completion doc records
the trivial shape.

If cognition's smoke reproduces on ORT-wasm but the cross-backend
comparison against M16's TVM satisfier can't run (no shared model,
different input shapes), M17 ships the ORT-only smoke and files a
§7.4 candidate for the cross-backend comparison workload. The "second
wasi:nn satisfier" claim survives — the interface accepts two
independent providers, even if the exhaustive apples-to-apples proof
waits.

### Failure — kick to M17b

Four failure classes that scope out to a follow-up milestone:

- **onnxruntime-wasm ships a shape cognition can't consume without
  significant rework.** E.g. producer ships wasm-MVP module rather
  than a wasm component (would break `wac plug` composition); or
  exports a completely different WIT than cognition's ORT wrapper
  assumed; or requires JS-side glue beyond the M15 `browser:webgpu`
  satisfier the M14/M15/M16 stack settled on. Stop M17 for a plan
  revision at 17.1; either negotiate producer-side changes or kick to
  M17b once a workable shape is available.

- **ONNX model availability blocks a meaningful smoke.** If no
  small, well-known ONNX model exercises the ORT-wasm operator
  coverage Phase 3 shipped, and cross-backend comparison against
  M16's VITS decoder isn't possible (VITS decoder was TVM-compiled;
  ONNX conversion is a separate task), the smoke can't prove
  anything material. Ship an operator-level unit test as an
  intermediate gate and file M17b for the real workload smoke.

- **wit-bindgen dialect regression at the wasm-cm layer.** M16.9.1/
  16.9.3 fixed the wit-bindgen 0.36-vs-0.44 wire-dialect mismatch for
  wac-plugged guests crossing resource seams bidirectionally. If ORT-
  wasm uses a different wit-bindgen version, or a different C-side
  bindings path (per its plan §4.2, either wit-bindgen `c` generator
  0.60.0+ or hand-written externs following the `tegmentum/tvm-rt-
  wasm` fork pattern), a symmetric bug may re-surface. §5.4 tracks
  the risk; if it fires, fix at the wasm-cm layer per M16 precedent
  and re-run — do not degrade the satisfier.

- **Perf: adapter dominates.** If the ORT satisfier's wall time is
  more than 3× M16's wasi-nn-tvm-webgpu row on comparable workload,
  the ORT-wasm runtime's compute path (not M17's adapter — the
  producer's compute) is delivering less throughput than the wasm-in-
  browser envelope should support. Not directly M17's problem to
  fix, but material for the completion doc and for
  onnxruntime-wasm's Phase 6 optimization work. Report and ship; the
  wager was "within 2-3×," not "faster than TVM."

---

## 4. Sub-task ledger

Ten sub-tasks. 17.1 + 17.2 are the load-bearing hand-off gates
(onnxruntime-wasm ships + cognition vendors); 17.3 + 17.4 are the
crate scaffolding + API delta; 17.5-17.7 are the adapter body +
compose + smoke; 17.8-17.10 are bench + doc.

| # | Status | Notes |
| --- | --- | --- |
| 17.1 | ⏸ planned | **Hand-off checkpoint (dependency on onnxruntime-wasm Phase 5).** Blocker gate — 17.2+ cannot fire until this lands. Verify against `~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md` Phase 5 (Testing & Validation) completion: the ORT-in-wasm artifact builds cleanly for `wasm32-wasip2`, passes its own operator-level unit tests + at least one integration test on a small ONNX model, ships as a wasm component with a stable exported WIT. Verify against producer-side artifact: `wasm-tools component wit onnxruntime.wasm` reports the shipped export shape. **Two branches** cognition's downstream work forks on: **(a)** ORT-wasm exports `wasi:nn` directly — cognition's satisfier is near-empty (compose-and-badge, 17.3-17.5 collapse); **(b)** ORT-wasm exports ORT-native session API (`onnx-runtime:session/*` or similar) — cognition's satisfier owns the wasi:nn adapter layer, mirror of M16's shape but for ORT instead of TVM. §5.1 discusses which is likely; 17.1 records which shipped. Confirm wit-bindgen version producer uses (0.36 vs 0.44+ dialect — matters for the M16.9.x wire-dialect fix reachability). Confirm producer imports `browser:webgpu@0.8.0` at the pinned SHA cognition already uses (per producer-side commit `e3d0629`). |
| 17.2 | ⏸ planned | **Vendor ORT-wasm artifact into cognition.** Three mechanism options: (a) git submodule of `~/git/onnxruntime-wasm/` under `wit-packages/host-onnx-runtime-wasm/` (or wherever the WIT + built artifact live), pinned to the Phase 5 completion SHA; (b) byte-copy of the WIT + shipped `.wasm` under `wit-packages/` matching the neutral-package pattern M16.1 established for `wasi:nn`; (c) Cargo dependency if the ORT-wasm project ships a Rust wrapper crate. Recommendation depends on 17.1's producer-side shape: submodule if the artifact evolves rapidly post-Phase 5; byte-copy if the artifact is stable and cognition wants offline-buildable reproducibility (matching M16.1's discipline). Deliverable: README with pinned SHA + version banner + ownership split; fresh `wasm-tools component wit wit/` resolves cleanly with wasi:nn (M16) + ORT-wasm (M17) both present; no transitive-dep collision. If ORT-wasm brings new wasi:* transitive deps not already in cognition's set, vendor them same-shape per M16 §5.11 precedent. |
| 17.3 | ⏸ planned | **API delta / mapping study.** Analogue of M16.2, deliverable-optional: if 17.1 branch (a) (ORT-wasm exports wasi:nn directly) then 17.3 is a config-check pass, ~20 min. If 17.1 branch (b) (ORT-native session API) then 17.3 is a full mapping table (deliverable: `docs/milestone-17-api-mapping.md`, sibling to `milestone-16-api-mapping.md`'s 819-line reference shape). Rows: wasi:nn entity → ORT-native entity; encoding-arm mapping (spec-native `onnx` — no `autodetect` repurposing per M16); tensor-dtype mapping (ORT's dtype enum vs wasi:nn's `FP16/FP32/FP64/BF16/U8/I32/I64` — record any coercion needed); execution-target mapping (`gpu` → the WebGPU-backed ORT variant; `cpu` → ORT's CPU EP if available in the wasm build; `tpu` → `unsupported-operation`); error-variant mapping (ORT's error taxonomy → wasi:nn's 9-arm `error-code`). Load-bearing decisions: **(i)** whether the ORT satisfier accepts multi-element `graph-builder` lists — ORT is single-blob-per-model native like TVM, so probably reject multi-element with `invalid-argument`; **(ii)** whether to also honor the `autodetect` encoding arm (peek first bytes, dispatch to `onnx` path) — recommended yes, low cost, aids consumer portability; **(iii)** whether to share code with `wasi-nn-tvm-component` via a `wasi-nn-adapter-common` crate up front or duplicate now + refactor later (§5.6 recommendation: duplicate now). Recommendation for all three: match M16's decisions where they carry over, diverge only where ORT's shape genuinely differs. |
| 17.4 | ⏸ planned | **Scaffold `crates/wasi-nn-ort-component/`.** Physical layout mirrors `crates/wasi-nn-tvm-component/` — the M16 pattern is the template. `Cargo.toml` wit-deps: `wasi-nn` (from M16.1, unchanged pin) + the ORT-wasm surface (from 17.2). `wit/world.wit` local world declaration: `world wasi-nn-ort { import <ort-wasm-surface>; export wasi:nn/tensor; export wasi:nn/graph; export wasi:nn/inference; export wasi:nn/errors; }`. `src/lib.rs` skeleton with `wasmos-provider-manifest` custom section per ADR-0001 pattern. Empty `Guest` impls returning `unsupported-operation` — placeholder body. `cargo component build`: OK. `wasm-tools validate`: OK. `wasm-tools component wit` on the output reports exports of `wasi:nn/{tensor,graph,inference,errors}@0.2.0-rc-2024-10-28` + import of the ORT-wasm surface. Cross-cutting choice: single crate vs. per-variant satisfier (M16's `WASI_NN_TVM_VARIANT` cfg gate pattern) — depends on whether ORT-wasm ships one variant or multiple (CPU-only vs GPU-accelerated). Recommendation: mirror whatever ORT-wasm ships. If it ships one WebGPU variant, one crate suffices. |
| 17.5 | ⏸ planned | **Implement `graph::load` adapter.** Fundamentally simpler than M16.4. Where M16 had to peek first-byte for autodetect + parse JSON envelope + read `.tar` from WASI preopen + parse `graph-io.json` sidecar, M17 hands ONNX bytes directly to ORT-wasm's session-load path: `if encoding == onnx { ort_wasm::session::load(bytes) }`. `autodetect` arm (if 17.3.ii recommends yes): first-byte peek — ONNX files start with `0x08` (protobuf varint for the model_version tag). All other encoding arms reject with `unsupported-operation` + per-arm message. Multi-element `graph-builder` reject with `invalid-argument`. Preserve M16's ordering discipline: canonical load-order enforcement if the ORT runtime is load-order-sensitive (M16.9.2 pattern) — depends on the ORT-wasm runtime's internal dispatch; likely not an issue since ORT sessions are self-contained, but verify at 17.5. `load-by-name(name)` → `not-found` (same as M16 — no cognition-side registry). |
| 17.6 | ⏸ planned | **Implement `graph-execution-context.compute` + tensor marshaling.** Same wasi:nn single-call shape as M16 (`compute(inputs: list<named-tensor>) -> result<list<named-tensor>, error>`). Adapter: (a) resolve each input's string name to ORT's input port (ORT tracks input names natively via session metadata — no sidecar parsing needed unlike M16.5), (b) marshal wasi:nn `tensor` into ORT's tensor shape (dtype coercion per 17.3 mapping table), (c) invoke ORT session's run method — where the JSPI-async chain fires transparently through the ORT-wasm runtime's `browser:webgpu` boundary, (d) marshal ORT outputs back to `named-tensor` list. Error helpers mirror M16.6 shape. Tensor-dtype coercion table per 17.3 — expected: fewer coercions needed than M16 because ORT natively supports the full wasi:nn dtype set (FP16/FP32/FP64/BF16/U8/I32/I64 all standard in ONNX). No I32↔U32 coercion analogous to M16's VITS-encoder case, unless a specific ORT model surfaces one. Multi-context coexistence per graph: verify at 17.6 execution. |
| 17.7 | ⏸ planned | **Compose script — `--provider=wasi-nn-ort-webgpu` variant.** Extend `scripts/compose-runtime.sh` with the new provider (mirror of the +90/-27 LoC M16.7 landed). Composition graph per variant: (1) `wac plug wasi_nn_ort_component.wasm --plug ort_wasm_runtime_component.wasm` — satisfies the M17 satisfier's ORT-wasm import with the vendored runtime; (2) standard wasi-shim + wasmcm-transpile pipeline. Resulting `inflect.adopt.wasi-nn-ort-webgpu.wasm` publishes `wasi:nn/*` at the outermost surface + `browser:webgpu/{gpu,types}@0.8.0` as the JS-side outstanding import (satisfied by the M15 router unchanged). `wasm-tools component wit` verification on the composed artifact confirms the shape. JS router path stays untouched (M16.8 precedent: wasi:nn is intra-wasm, no JS-side leakage). |
| 17.8 | ✅ landed | **E2E smoke test — closed at ARGMAX=470.** Ships as ORT-native consumer crate `crates/wasi-nn-ort-mobilenet-smoke/` (chose MobileNetV2 path over VITS-share per §5.3 — VITS→ONNX conversion not in scope). World imports `wasi:nn/*` + `wasi:cli/imports@0.2.3`, exports `wasi:cli/run@0.2.3`; reads model/input from a WASI preopen via `std::fs::read`, calls `graph::load(bytes, onnx, gpu)`, computes, argmax-checks against `~/git/onnxruntime-wasm/tests/fixtures/mobilenetv2_reference.json` (expected `argmax=470`). Compose script extended: `bash scripts/compose-runtime.sh --provider=wasi-nn-ort-mobilenet-smoke` wac-plugs the smoke onto `inflect.composed.wasi-nn-ort-webgpu.wasm` (no wasi-rs shim, no wasmcm-transpile) and produces `target/wasm32-wasip1/release/inflect.native.wasi-nn-ort-mobilenet.wasm` — a `wasi:cli/command`-shaped artifact runnable under `browser-webgpu-host`. **Producer bug fixed and landed** (`onnxruntime-wasm@46c8ff8`): wit-bindgen-c return-polarity in `src/driver/host_onnx_runtime_impl.cc` inverted at 10 sites (`session::load` + `session::run`). Verified end-to-end via `browser-webgpu-host --dir …/fixtures:/models target/…/inflect.native.wasi-nn-ort-mobilenet.wasm /models/mobilenetv2.ort /models/mobilenetv2_sample.bin` → `SAMPLES=1000 ARGMAX=470 ARGMAX_VALUE=15205.501 INFERENCE_MS≈298`. See §8 of `milestone-17-api-mapping.md` for the fix details. |
| 17.9 | ⏸ planned | **Perf bench + perf-doc rows.** Sibling script `scripts/bench-wasi-nn-ort-webgpu.sh` + driver `web/test/bench-runtime-wasi-nn-ort-webgpu.mjs`. Additional row in `docs/perf-ort-vs-tvm.md` under a new "M17 wasi:nn ORT variants" section. Expected shape: `inference_median_ms` within 2-3× of M16's wasi-nn-tvm-webgpu row on comparable workload. The perf-doc's whole point since its inception has been ORT-vs-TVM comparability at cognition's scale; M17 closes that comparison through a matched `wasi:nn` boundary shape. Delta-vs-M16 analysis in the bench section: what does the adapter cost look like on ORT? (should match M16's "architecturally free at this scale" finding — the adapter's envelope-parse + tensor-marshal + WIT-crossing cost is small relative to inference). If ORT-wasm's Phase 6 optimization work hasn't landed, perf may be undertuned; the perf-doc records the state and gestures at producer-side follow-up. |
| 17.10 | ⏸ planned | `docs/milestone-17-completion.md` in the shape of `milestone-16-completion.md`. Reconcile 17.1-17.9. Record: onnxruntime-wasm pinned SHA + branch (a) or (b); vendor mechanism chosen at 17.2; whether the mapping table (17.3) shipped or collapsed to config; which §5 contingencies fired; cross-backend smoke outcome (or §7.4 defer); perf delta vs. M16 wasi-nn-tvm rows; wasi-nn-ort-component wasm size. Cross-link ORT-wasm SHA + M16 completion for lineage. |

---

## 5. Contingencies and known risks

Enumerate the unknowns. Where M16 §5 hedged against spec interpretation
+ compile-first-vs-runtime-load impedance mismatches (both of which
were satisfier-internal risks), M17 §5 hedges against producer-side
shape uncertainty (out-of-repo dependencies) + cross-backend
compatibility gotchas surfacing at the composition boundary.

### 5.1 — Onnxruntime-wasm shipping shape unknown

The load-bearing unknown. `~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`
Phase 4 (WIT Integration) describes the artifact as an `onnxruntime.wasm`
component with **two imports** (`browser:webgpu/gpu@0.9.0` +
`browser:webgpu/types@0.9.0`) but does not commit to a specific
**export** shape. Two plausible branches at Phase 5:

- **Branch (a): ORT-wasm exports `wasi:nn` directly.** Producer-side
  authors decide wasi:nn is a natural export surface for an ONNX
  runtime, ship it as the shipped API. Cognition's M17.3-17.5
  collapses to configuration + compose; the "adapter crate" becomes
  a manifest holder. **Estimated cognition-side work: ~3 days.**
- **Branch (b): ORT-wasm exports ORT-native session API** (e.g. an
  `onnx-runtime:session/*` package, or a lower-level `create-session`
  / `run` / `release-session` primitive). Cognition owns the wasi:nn
  adapter layer, mirror of M16's shape but wrapping ORT instead of
  TVM. **Estimated cognition-side work: ~2-3 weeks (M16 shape).**

**Which branch is likely?** The producer-side plan's §"The wasi:nn
composability story (M16 + M17)" (lines 86-100) explicitly frames
ORT-wasm as growing "the same wasi:nn export" as cognition's TVM
satisfier — suggesting branch (a). But the plan's Phase 4 focuses on
the compute-import side, not the export side; whether wasi:nn export
lands in ORT-wasm itself or in a downstream adapter is a decision
producer-side authors will make at Phase 4 time.

**Contingency:** cognition tracks producer-side progress via check-ins
during the ORT-wasm authoring window. When Phase 4 lands, 17.1 fires
with the actual shape observed. If branch (a), celebrate and collapse
17.3-17.5. If branch (b), execute M16 shape against ORT. Either way,
cognition is not blocked on producer-side execution — cognition's work
starts at Phase 5 completion regardless.

### 5.2 — ONNX bytes vs pre-compiled TVM tars

Cognition's M16 encoding decision (repurpose `autodetect` + bundle
envelope pointing at `.tar` in WASI preopen) is TVM-specific. M17's
ORT satisfier honors wasi:nn's `onnx` encoding arm natively —
`load(onnx-bytes, onnx, gpu)` just works because ORT is runtime-graph-
load-shaped.

**Consumer-side consequence:** consumers of cognition's *TVM* satisfier
pass `autodetect` + a bundle envelope. Consumers of cognition's *ORT*
satisfier pass `onnx` + raw ONNX bytes. **This is not a satisfier bug
— it's a consequence of the two backends' compile-vs-load axes.** The
mapping table at 17.3 records this asymmetry.

**Contingency:** consumers who want backend-neutral code write against
`autodetect` — both satisfiers implement it (M16 as bundle-envelope
first-byte peek; M17 as ONNX first-byte peek per 17.5). The
`autodetect` arm becomes the wire cognition consumers portable across
both backends. Any consumer that hard-codes `onnx` or hard-codes a
bundle envelope is opting into one backend explicitly.

### 5.3 — Model compatibility for smoke tests

M16's `wasi-nn-vits-smoke` uses cognition's VITS decoder compiled to
TVM's Relax-IR `.tar` format. This model was **not converted to
ONNX** as part of cognition's pipeline; the ONNX→TVM lowering happens
at cognition's `tvm_compile.py` step, but the intermediate ONNX
representation isn't necessarily preserved as a shippable artifact.

**Consequence for M17.8:** the same smoke consumer source can only
run against both satisfiers if a comparable ONNX model exists — either
(a) preserve/regenerate the VITS decoder's pre-lowered ONNX form, or
(b) find a different model that has both an ONNX representation
consumable by ORT-wasm AND a TVM-compiled representation consumable
by M16's TVM satisfier, or (c) ship separate ORT-native and TVM-native
smokes and defer the cross-backend proof.

**Contingency:** if (a) is quick (just preserve the intermediate),
land it. If (b) exists in ORT-wasm's Phase 5 test set, use that model
for both. Otherwise (c) — ship M17's ORT-native smoke, file §7.4 for
the cross-backend workload once a shared model is available. This
does **not** block the M17 "second wasi:nn satisfier" claim; it only
weakens the cross-backend consumer-portability proof.

### 5.4 — wasm-cm dialect regressions

M16.9.1 (input direction) + M16.9.3 (owned-return direction) fixed
the wit-bindgen 0.36-vs-0.44 wire-dialect switch at the wasm-cm layer
for wac-plugged guests crossing resource seams bidirectionally. The
fixes assumed cognition's `wasi-nn-tvm-component` is built with
wit-bindgen 0.44+; the M16 completion §7.6 noted a coverage gap at
wasm-cm's Wall 11 direct-dispatch scalar path.

**If ORT-wasm uses:**
- **wit-bindgen 0.44+ (matching M16 satisfier):** M16 fixes cover the
  symmetric paths; expected clean.
- **wit-bindgen 0.36 (older dialect):** the a55c9e4 rep-on-wire path
  is what the M16 satisfier's fix explicitly *preserves*; ORT-wasm
  under 0.36 should also work. Verify at 17.1.
- **Hand-written C externs** (per producer-side plan §4.2 alternative
  path, following `tegmentum/tvm-rt-wasm@0656832` pattern): the
  hand-written externs may pack `own<T>` values differently from
  either wit-bindgen dialect. §7.6 M16 gap may surface asymmetrically
  on the ORT path.

**Contingency:** if any resource-crossing bug fires during 17.7-17.8,
diagnose at the wasm-cm layer per M16 precedent (Wall 7 FAST scalar
path + Wall 11 direct-dispatch scalar + Wall 17 owner/borrow
discrimination — all previously touched). Fix upstream in wasm-cm and
re-run cognition's smoke. Do not degrade the satisfier.

### 5.5 — Perf expectations

ORT has **more mature kernels** than cognition's TVM stack — decades
of Microsoft engineering polish on the CPU EP + years of the CUDA/
DirectML EPs. But ORT-in-wasm pays the same wasm-interpreter loop
cost as TVM-in-wasm. The M17 satisfier's job is not to make ORT
faster — it's to make ORT accessible via `wasi:nn`.

**Expected shape:** within a factor of 2-3× of M16's wasi-nn-tvm-
webgpu row on comparable workload. Not dramatically faster (TVM's
kernel fusion is aggressive at cognition's model shape); not
dramatically slower (ORT's Phase 6 optimization work should close any
early-stage gaps). §5.5 recommendation: bench, record, do not
optimize on the M17 side — any optimization opportunity is
producer-side inside `~/git/onnxruntime-wasm/`.

### 5.6 — Adapter refactoring — duplicate vs share

`crates/wasi-nn-tvm-component/`'s adapter code (~1588 LoC) has some
shape that would apply symmetrically to `crates/wasi-nn-ort-
component/`: the wasi:nn resource-shape scaffolding, error mapping
helpers, tensor-marshal glue. A shared `crates/wasi-nn-adapter-
common/` crate is a possible refactor.

**Two options:**
- **Duplicate now, refactor later.** M17.4 physical-layout-mirrors
  M16's crate; both crates independently own their adapter code.
  After M17 ships and both are stable, §7.2 extracts the shared
  shape.
- **Refactor first, then implement M17 against the shared crate.**
  Extract `wasi-nn-adapter-common` as an M17 sub-task, then M17.4
  builds atop it.

**Recommendation:** duplicate now (option 1). The two backends'
adapter code will *look* similar but their marshaling details may
diverge unpredictably (different dtype tables, different error
taxonomies, different session-lifetime rules). Extracting the shared
shape prematurely lands wrong abstractions. Refactor at §7.2 with
both satisfiers as source material — the true shared shape is easier
to see with two working examples than one.

### 5.7 — Cross-org WIT collisions (repeat from M16.5.10)

Fresh `wasm-tools component wit wit/` resolve at 17.2 detects any
transitive-dep collision between M17's ORT-wasm imports and cognition's
existing WIT set (wasi:nn @M16, browser-webgpu @M15, host-tvm-runtime
@M14, host-onnx-runtime @earlier, all the wasi:* transitive deps).
M16.5.10 predicted low likelihood based on M15's clean resolve; that
prediction held. M17 repeats the same discipline.

**Contingency:** if a collision fires, either bump the transitive dep
to align or negotiate a shared pin across the org. Matches M15.1's /
M16.1's same-shape contingency.

### 5.8 — Producer-side pace uncertainty

`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md` estimates 11-17 weeks
(3-4 months) for MVP. That estimate is producer-side authors' —
cognition has no control over the actual pace. M17 sub-tasks stay ⏸
planned until 17.1 clears. If producer-side work slows (large-scope
Phase 3 operator coverage, unforeseen CMake/wasi-sdk friction),
cognition's M17 slips by the same amount.

**Contingency:** cognition's other work is not blocked on M17. M18
and beyond can proceed on other tracks (§7.3 WebNN-bridge, §7.5
consumer migration decisions) while M17 waits on producer-side
completion. If the wait exceeds ~6 months, revisit priority ordering
with alternative paths (§7.1 wonnx-wasm as third satisfier candidate
is smaller-scope and might land first).

### 5.9 — ORT operator coverage gaps

ORT-wasm's Phase 3 (Core Operators, 4-6 weeks) covers the "top 8"
operators (MatMul/Gemm, Conv, activations, elementwise, batchnorm,
pooling, reshape/transpose, concat/split). Phase 6 (Optimization,
ongoing) expands coverage.

**If cognition's chosen smoke model uses an operator not covered in
ORT-wasm's Phase 5 shipping set,** the smoke fails at model load or
compute time with a "kernel not registered" error. Not directly
cognition's bug — but blocks M17.8 smoke.

**Contingency:** pick a smoke model whose operator set matches
ORT-wasm's Phase 5 coverage (per producer-side release notes). MNIST
(matmul + relu + convolution, all Phase 3 tier-1) is a safe choice.
Larger models (ResNet-18, BERT-tiny, per producer-side plan §5.2)
may or may not work depending on producer-side timing. Match the
smoke ambition to the actual operator coverage at 17.1 hand-off.

---

## 6. Cross-references

- [`docs/milestone-14-plan.md`](milestone-14-plan.md) — the WebGPU
  compute path M17's ORT satisfier consumes via `browser:webgpu@0.8.0`.
- [`docs/milestone-15-plan.md`](milestone-15-plan.md) +
  [`milestone-15-completion.md`](milestone-15-completion.md) —
  browser:webgpu@0.8.0 as the shared WebGPU-WIT surface M17 inherits.
- [`docs/milestone-16-plan.md`](milestone-16-plan.md) — the first
  wasi:nn satisfier plan; M17 mirrors its shape for the ORT backend.
- [`docs/milestone-16-completion.md`](milestone-16-completion.md) —
  the M16 outcomes M17 rides atop; §7.1 recommended this milestone.
  §7.6 recorded the Wall 11 wasm-cm gap M17 §5.4 may re-surface.
- [`docs/milestone-16-api-mapping.md`](milestone-16-api-mapping.md)
  — the 819-line mapping-table shape M17.3 mirrors if 17.1 branch (b)
  fires.
- [`docs/architecture.md`](architecture.md) Part II §6/§7/§20 — the
  compute-target end-game; M17 adds a second Layer-3 standard-
  interface satisfier atop cognition's existing Layer-1 (TVM) +
  Layer-2 (tegmentum:ai/inference) surfaces.
- [ADR-0004 — host:compute layered targets](adr/0004-host-compute-targets.md)
  — the wager M14/M15/M16 settled; M17 doesn't touch the layered-
  targets model, only adds a second wasi:nn provider on the shared
  Layer-3 seam.
- [`docs/perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) — the perf table
  M17.9 extends with the wasi-nn-ort row(s). The perf-doc's whole
  point since its inception has been ORT-vs-TVM comparability at
  cognition's scale; M17 closes that comparison end-to-end through a
  matched `wasi:nn` boundary shape.
- [`crates/wasi-nn-tvm-component/`](../crates/wasi-nn-tvm-component/)
  — the sibling satisfier crate M17's new `crates/wasi-nn-ort-
  component/` physical-layout-mirrors.
- [`crates/wasi-nn-vits-smoke/`](../crates/wasi-nn-vits-smoke/) —
  the M16 consumer M17 potentially reuses (per §5.3).
- [`wit-packages/wasi-nn/`](../wit-packages/wasi-nn/) — the vendored
  wasi:nn spec (`WebAssembly/wasi-nn@71320d9`,
  `wasi:nn@0.2.0-rc-2024-10-28`), unchanged pin from M16.
- **Producer-side (out-of-cognition-repo)**:
  - [`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`](../../onnxruntime-wasm/IMPLEMENTATION_PLAN.md)
    — the 863-line producer-side plan; Phases 1-6. Aligned to
    `browser:webgpu@0.8.0` at commit `e3d0629` per M15 direction.
  - [`~/git/onnxruntime-wasm/README.md`](../../onnxruntime-wasm/README.md)
    — high-level intro.
  - [`~/git/wonnx-wasm/`](../../wonnx-wasm/) — the §7.2 candidate
    (already-shipping Rust-native ONNX-in-wasm; potential third
    satisfier).
- **Upstream / spec**:
  - [`WebAssembly/wasi-nn@71320d9`](https://github.com/WebAssembly/wasi-nn/tree/71320d95b8c6d43f9af7f44e18b1839db85d89b4)
    — the wasi:nn spec (`wasi:nn@0.2.0-rc-2024-10-28`).
  - [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit)
    — the shared cross-org WIT-adoption pattern M17 inherits via ORT-
    wasm's browser:webgpu imports.
  - [`bytecodealliance/wasmtime` `crates/wasi-nn/`](https://github.com/bytecodealliance/wasmtime/tree/main/crates/wasi-nn)
    — upstream reference-implementation set (all host-linked; M16 was
    the first in-wasm sibling, M17 is the second).

---

## 7. Roadmap / follow-ups

Ordered by proximity to load-bearing paths.

### 7.1 — M18 candidate: `wonnx-wasm` as third wasi:nn satisfier

**Smallest scope of the three** wasi:nn satisfier candidates.
[`~/git/wonnx-wasm/`](../../wonnx-wasm/) is already-shipping Rust-
native ONNX inference wrapped as a wasm component (~49KB core / 3.1M
variant) using `wonnx-core` + `wgpu`. Currently uses `NativeWebGpu`
backend; an `ImportedWebGpu` backend (component-imported WebGPU,
symmetric to cognition's `browser:webgpu` import shape) is in progress.

Retrofitting to a wasi:nn satisfier is the same shape as M17's
adapter layer: wrap the shipped `component:wonnx/wonnx-session@0.1.0`
API in a wasi:nn adapter component. Smaller scope than M17 (already
wasm-component-shaped, already Rust-native, already WebGPU-accelerated)
— a weeks-scale successor once ImportedWebGpu backend lands.

**Value:** three independent wasi:nn satisfiers at cognition's disposal
proves the interface's cross-backend portability *twice over*, and
gives consumers a size-vs-capability trade-off (wonnx is smaller than
ORT — targets 5-10 MB vs 50+ MB — matters for browser distribution).

Priority behind other §7 items unless a specific consumer emerges
asking for it; the second wasi:nn satisfier is more valuable
demonstrating the cross-backend point than the third.

### 7.2 — Shared `wasi-nn-adapter-common` crate

If §5.6 landed with duplication (recommendation: yes), refactor the
shared shape once M17 has stabilized. Both `wasi-nn-tvm-component`
and `wasi-nn-ort-component` in the workspace lets the abstractions
be *seen* rather than *guessed* — the true shared shape is easier to
extract with two working examples than one.

Candidate shared code: wasi:nn resource-shape scaffolding, error
mapping helpers, tensor-dtype coercion table, generic
`autodetect`-first-byte-peek dispatch, `wasmos-provider-manifest`
custom-section boilerplate. Non-shared: backend-specific session-
lifetime, backend-specific encoding-arm dispatch, backend-specific
tensor marshaling.

Scope: 1-2 weeks post-M17 stabilization. Not a milestone in its own
right; land as a refactor commit set once both crates have shipped and
production-tracked for 3-6 months.

### 7.3 — WebNN-bridge wasi:nn satisfier

Unchanged from M16 §7.3. The **browser-native** direction. If browser
WebNN maturity crosses a threshold — currently Chrome/Edge behind
flags only, no Firefox/Safari story — a fourth satisfier could bridge
wasi:nn calls to `navigator.ml.*` (Web Neural Network API). Would
give browsers access to platform-native accelerators (ANE on Apple
silicon, NPUs on Windows AI PCs, etc.) without shipping a TVM/ORT-
sized wasm blob.

Currently blocked on browser maturity. Chrome enabled WebNN behind a
flag in 2023; Edge similar; Firefox/Safari have no shipping
implementation. Revisit annually.

### 7.4 — Full VITS pipeline in ORT-wasm

If a VITS-shape ONNX conversion is feasible (verify at 17.8), retrofit
the M17 smoke to run the same VITS decoder cognition's TVM path runs.
Would give cognition a **direct cross-backend comparison**: same
model, same input, both wasi:nn satisfiers, output-quality parity.
Validates the "cross-backend portability at cognition's scale" claim
end-to-end at cognition's real workload rather than a toy MNIST/BERT.

Not blocking for M17 completion — §5.3 already accepted that model-
availability may force a smaller smoke. Follow-up milestone if
feasible; §7.6 (cross-org wasi:nn adoption) is more valuable in the
short term.

### 7.5 — Retrofit inflect-component onto wasi:nn

Unchanged from M16 §7.7 — the per-workload migration decision. With
two wasi:nn satisfiers shipping post-M17, the argument for consumers
moving off `tegmentum:ai/inference` gains weight (they can pick TVM
or ORT backend by composition rather than being tied to whatever
`inference-provider-tvm` wraps). But the migration is still not
free — some of `tegmentum:ai/inference`'s bundle-shape autodetect +
metadata sidecar + shape-generality reconciliation logic would need
to move into either the satisfier or the consumer.

Post-M17 per-workload decision.

### 7.6 — Cross-org wasi:nn adoption + evangelism

Unchanged from M16 §7.8, but sharper with two satisfiers shipping.
Once M17 lands, cognition owns *two* browser-side wasi:nn
implementations; the ecosystem-level claim ("wasi:nn is not a native-
runtime-only interface any more; wasm components can satisfy it
against WebGPU via the M14/M15/M16/M17 shape, with backend choice as
a composition decision") is dramatically stronger. Blog post,
WebAssembly CG note, potentially a Bytecode Alliance presentation.

Post-M17 activity. Not a milestone in its own right.

### 7.7 — Upstream `precompiled` / `tvm` encoding arm to wasi:nn spec

Unchanged from M16 §7.4. Once M16's `autodetect`-repurposing has 3-6
months of production track record, file an issue against
`WebAssembly/wasi-nn` proposing a first-class `precompiled` or `Tvm`
encoding arm. M17's presence in the story sharpens the "cognition has
two wasi:nn satisfiers; one is compile-first and would benefit from a
proper spec arm" framing.

Non-urgent; the `autodetect` path works. Land after M16 has production
data + M17 has shipped for backend-choice contrast.

---

## 8. Reference

- [`docs/architecture.md`](architecture.md) Part I §11 — the
  semantic-abstraction invariant M17 preserves.
- [`docs/architecture.md`](architecture.md) Part II §6/§7/§20 — the
  compute-target end-game.
- [`docs/milestone-16-plan.md`](milestone-16-plan.md) — the pattern
  M17 mirrors.
- [`docs/milestone-16-completion.md`](milestone-16-completion.md) —
  the outcomes M17 builds atop.
- [`docs/perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) — the perf table
  M17.9 extends with the M17 rows.
- [`crates/wasi-nn-tvm-component/`](../crates/wasi-nn-tvm-component/)
  — the sibling M17 physical-layout-mirrors.
- [`crates/wasi-nn-vits-smoke/`](../crates/wasi-nn-vits-smoke/) —
  the potential shared smoke consumer per §5.3.
- [`wit-packages/wasi-nn/`](../wit-packages/wasi-nn/) — the vendored
  wasi:nn spec, unchanged pin.
- [`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`](../../onnxruntime-wasm/IMPLEMENTATION_PLAN.md)
  — the producer-side plan cognition consumes.
- [`~/git/wonnx-wasm/`](../../wonnx-wasm/) — §7.1 third-satisfier
  candidate.
- [`WebAssembly/wasi-nn@71320d9`](https://github.com/WebAssembly/wasi-nn/tree/71320d95b8c6d43f9af7f44e18b1839db85d89b4)
  — the spec pin.
- [`tegmentum/browser-wit`](https://github.com/tegmentum/browser-wit)
  — the shared WebGPU-WIT surface both cognition's TVM path and ORT-
  wasm import.
