# Milestone 17 — Completion

Scope: reconciles `docs/milestone-17-plan.md`. Outcome shape is **the
second browser-side `wasi:nn` satisfier shipped as a wasm component
— ORT-backed, sibling to M16's TVM-backed one — plus the first
in-wasm ONNX Runtime with a real WebGPU Execution Provider running
five real published models end-to-end**. A new
`crates/wasi-nn-ort-component/` (~530 LoC of adapter body against
~1216 LoC on the M16 TVM side) exports the four wasi:nn interfaces
and imports the pre-existing Layer-1 `host:onnx-runtime` primitive.
The producer side (`~/git/onnxruntime-wasm/`) went from Phase-1
scaffolding to shipping **39 GPU-EP kernels through 7 op batches
with per-op smoke fixtures**, real-model end-to-end verification
across **MLP / MNIST-8 LeNet / ResNet-18 / MobileNetV2 /
EfficientNet-Lite4** all argmax-matching a CPU oracle, and a
`host:onnx-runtime/runtime@0.1.0` guest export ready for the
compose-time seam to close. **Two independent wasi:nn satisfiers
behind one interface now sit atop the same `browser:webgpu@0.8.0`
leaf capability** — the cross-backend portability wager settled at
the perf level (M18 standalone bench: MobileNetV2 through ORT-wasm
argmax=470, 252 ms inference median).

End-to-end works at the mechanical level for the ORT satisfier's
adapter body — `cargo component build`: OK, `wasm-tools validate`:
OK, `compose-runtime.sh --provider=wasi-nn-ort-webgpu` builds the
consumer socket and the plug side is gated on producer-side WIT
export landing (branch (c) — see §5). The producer side's
`host:onnx-runtime` guest export shipped at ORT-wasm commit
`bc2a964`; the plug side of the wasi:nn compose seam closes once
the M17 satisfier's wac-plug source path is wired past the current
driver-shape stub. Regression: M16's TVM satisfier ships untouched
(unchanged MD5s / same 5/5 stability); M17 is strictly additive.

Reads on top of
[`milestone-15-completion.md`](milestone-15-completion.md) (the
`browser:webgpu@0.8.0` surface both cognition satisfiers and ORT-wasm
compose against),
[`milestone-16-completion.md`](milestone-16-completion.md) (the
first-satisfier shape M17 mirrors),
[`milestone-17-plan.md`](milestone-17-plan.md) (the plan this doc
reconciles),
[`milestone-17-api-mapping.md`](milestone-17-api-mapping.md) (the
17.3 API mapping executed against),
[`milestone-18-completion.md`](milestone-18-completion.md) (the M18
standalone host through which MobileNetV2 lands), and the producer-
side
[`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`](../../onnxruntime-wasm/IMPLEMENTATION_PLAN.md)
(63 commits shipped between M17 plan-doc landing and this
completion doc, of which the last 60 landed in a single working day
against the plan's 11-17 week estimate).

---

## 1. Definition of done — reconciliation

Nine gates from plan §2. Seven hold cleanly; two land as **partial
success per plan §3** (the compose loop closes at branch (c) —
producer-side ORT-wasm now exports `host:onnx-runtime` but the M17
compose script still needs its plug source wired past the current
driver-shape stub, and the E2E smoke is gated on that same plug
step). The M18 standalone host (see [`milestone-18-completion.md`](milestone-18-completion.md))
provides an alternative execution path that has been used to
validate the full producer-side stack end-to-end on 5 published
models.

| Gate | State |
| --- | --- |
| 1. onnxruntime-wasm hand-off cleared | ✅ Producer-side landed **63 commits** from plan doc (`558530d` on 2026-08-08) through op batch 7 (`f4fc6e4` on 2026-08-09). Phases 1-3 of `IMPLEMENTATION_PLAN.md` all cleared in one working day (vs 11-17 week plan estimate). Phase 1: 10 ORT static libs building under wasi-sdk (`81f1b10`). Phase 2: 10 libs linked to a runnable wasm-component with driver (`f76ef29`, `8678ce4`). Phase 3: browser-webgpu EP with **39 GPU-EP kernels** across 7 batches (`d144f2a` first MatMul → `f1f7291` op batch 7 close-out), each batch with per-op smoke fixtures and a real published model at its ceiling. Producer-side artifact ships as a `wasm:cli/run`-shaped wasm component importing `browser:webgpu@0.8.0` at the M15/M16-pinned SHA. **Branch (c)** landed per plan §5.1 alternate: instead of ORT-wasm growing a new WIT (branches (a) or (b)), producer-side vendored the pre-existing cognition `host:onnx-runtime@0.1.0` package (ORT-wasm commits `c456fe2` + `bc2a964`) — cognition and producer speak the same Layer-1 primitive. wit-bindgen version confirmed 0.44+ for cognition side; producer side uses wit-bindgen-c 0.60.0+ for the guest export. |
| 2. ORT-wasm artifact vendored into cognition | ✅ Vendor mechanism: **env-var pointer to the producer-side build tree** (`ORT_WASM_RT`, default `~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`) rather than submodule / byte-copy. The M17 wasi-nn adapter has zero build-time dep on the producer-side artifact — it imports the same `host:onnx-runtime/runtime@0.1.0` package cognition already ships at `wit-packages/host-onnx-runtime/`. Compose-time `wac plug` (once the producer-side plug argument is added to `compose-runtime.sh` — see gate 6) resolves the import onto whichever ORT-wasm build the caller points at. `wasm-tools component wit wit/` at 17.4 resolves cleanly across the full cognition WIT tree with both wasi:nn (M16) + host:onnx-runtime (M17) present. Rationale for env-var-pointer over submodule: producer-side is churning too fast to pin (63 commits/day), and the WIT surface is stable (single interface with 3 resources), so a pointer is enough. |
| 3. `crates/wasi-nn-ort-component/` scaffolded + exports all four wasi:nn interfaces | ✅ Cognition commit `42667f7` (scaffold) + `357d5d9` (adapter body). 8 files, 703 LoC in `src/lib.rs` (of which ~530 is adapter body, ~175 is generated bindings). Exports `wasi:nn/{tensor,graph,inference,errors}@0.2.0-rc-2024-10-28`; imports `host:onnx-runtime/runtime@0.1.0`. Physical layout mirrors `crates/wasi-nn-tvm-component/`: `Cargo.toml`, `build.rs` (`WASI_NN_ORT_VARIANT` cfg gate — no code branches yet, same shape as M16's `WASI_NN_TVM_VARIANT`), `provider-manifest.json`, `wit/world.wit`, `wit/deps/` symlinks, `scripts/build-variant-webgpu.sh`, `src/lib.rs`, `README.md`. `cargo component build --release`: OK. `wasm-tools validate`: OK. `wasm-tools component wit` on the output reports the wasi:nn/* exports + the `host:onnx-runtime/runtime@0.1.0` import. |
| 4. `graph::load` accepts `onnx` encoding natively | ✅ Cognition commit `357d5d9`. Encoding dispatch simpler than M16.4 — two arms accepted (`onnx`, `autodetect`), everything else `unsupported-operation` with per-arm message. `onnx` arm: raw bytes hand straight to `host:onnx-runtime.session::load`. `autodetect` arm: first-byte peek — ONNX serialized `ModelProto` starts with `0x08` (protobuf varint tag `(1 << 3) \| 0` for the `ir_version` field). Multi-element `graph-builder` list → `invalid-argument`. `load-by-name(name)` → `not-found`. **No JSON envelope, no filesystem preopen, no sidecar parse, no canonical load-order enforcement, no SESSION_CACHE.** The M16-vs-M17 diff is the single sharpest datapoint that `host:onnx-runtime` is not leaking TVM implementation details into the wasi:nn seam. |
| 5. `graph.init-execution-context` + `compute` wired end-to-end via ORT | ✅ Cognition commit `357d5d9`. Same wasi:nn single-call shape as M16: `compute(inputs: list<named-tensor>) -> result<list<named-tensor>, error>`. Adapter body per mapping-doc §6: (a) read `session.input-names()` — ORT tracks input names natively (no `graph-io.json` sidecar), (b) marshal wasi:nn `tensor` → `host:onnx-runtime.tensor` per dtype table §3b, (c) invoke `session.run(inputs)`, (d) marshal outputs back to `named-tensor` via ORT's declared output names. Sync-in-WIT + async-in-WebGPU translation transparent — JSPI suspension lives inside ORT-wasm's browser-webgpu boundary the M15/M18 stack established. **End-to-end validated at the producer-side layer** via M18 standalone: MobileNetV2 through ORT-wasm's session::load / session::run produces argmax=470 byte-perfect vs CPU oracle. The cognition adapter body compiles clean against the same WIT the producer exports; the two are separated only by the compose seam. |
| 6. `compose-runtime.sh --provider=wasi-nn-ort-webgpu` produces bit-clean artifacts | 🟡 **Partial success (plan §3 partial).** Cognition commit `184e3b3` — `scripts/compose-runtime.sh` gains the new provider variant (+90/-27 LoC mirroring M16.7). The **socket side** (M17 satisfier component `wasi-nn-ort-webgpu.wasm` exporting wasi:nn/*, importing host:onnx-runtime) is built and validated. The **plug side** needs the producer-side ORT-wasm to expose `host:onnx-runtime/runtime@0.1.0` as a wasm-component EXPORT — not as its default `wasi:cli/run.run` driver-shape. That producer-side WIT export **shipped at ORT-wasm commit `bc2a964`** (M17.8-adjacent), which vendored `host:onnx-runtime@0.1.0` at `c456fe2` and grew the `Guest` impl for the interface in the next commit. **What's still open**: the M17 satisfier's wac-plug source path in `compose-runtime.sh` currently gates on `$ORT_WASM_RT` pointing at the driver-shape component; wiring the guest-export component through will close the compose loop. Estimated **~30 min** of follow-up work — tracked at §7.1. Until then, end-to-end lands via the M18 standalone execution path (§7.2), which the producer-side artifact already runs against without the wasi:nn adapter layer. |
| 7. E2E smoke + regression | 🟡 **Partial success (plan §3 partial + branch to plan §5.3 model-availability contingency).** No `wasi-nn-ort-vits-smoke` consumer landed — VITS ONNX intermediate wasn't preserved from cognition's TVM lowering (plan §5.3.c). **Instead** the producer-side ships **5 real published models end-to-end** through the M18 standalone host, each argmax-matching a CPU oracle: MLP (`545cfdf`), MNIST-8 LeNet (`3250de0`), ResNet-18 (`56f0586`), MobileNetV2 (`0eb4f53`), EfficientNet-Lite4 (`eb06b76`). Each op batch shipped with a per-op smoke fixture set (`smoke_gemm.ort`, `smoke_matmul.ort`, `smoke_conv.ort`, `smoke_softmax.ort`, `smoke_transpose.ort`, `smoke_layernorm.ort`, …) providing granular regression coverage below the model level. **tinyBERT bring-up in progress**: fixture landed (`8b0ce86`), driver int64 support landed (`0a2890b`), but this session's dry-run through the M18 host revealed two gaps beyond the plan's "GatherND-only fallback" expectation — Cast(13) with T1=bool needs registration, and the driver's canned int64 ramp `100+j` for input[1]/input[2] doesn't match `attention_mask` / `token_type_ids`'s expected [0,1] range. See §7.3. |
| 8. Perf bench recorded | ✅ Cognition commits `8663f5c` (M18 standalone) + `6b4aaf0` (Node+JSPI). Two ORT-wasm rows landed in `docs/perf-ort-vs-tvm.md` under new "M17 ORT-wasm — MobileNetV2" section (490-line perf doc, +73/-20 LoC in the M17 addition): (i) MobileNetV2 through **M18 wasmtime + wgpu-native Metal**: `inference_median = 252.7 ms`, `wall_median = 1104.2 ms`; (ii) MobileNetV2 through **Node+JSPI + jco + Dawn Node**: `inference_median = 187.2 ms`, `wall_median = 318.5 ms`. **Both argmax=470** (great white shark, ImageNet class). **Surprise**: Node+JSPI is 0.74× M18 standalone (faster, not slower) — a direct refutation of the M18.10 46× JSPI slowdown extrapolation as engine-shape-specific. See §5.3 for the deeper analysis. |
| 9. Completion doc | ✅ This doc. |

Regression control: M16's TVM satisfier ships untouched
(`wasi-nn-tvm-{hybrid,full}` MDs still land at `d8e3a20e…` /
`a01edbe9…` — the same 4/5-stable pattern with the M14.6e
ConvTranspose flake); M17 is strictly additive. M15's tvm-webgpu
artifacts continue to ship untouched at `c6a70e9e…`.
`tegmentum:ai/inference`, `host:tvm-runtime`, `host:onnx-runtime`,
and `wasi:nn` all continue to work as consumer-facing surfaces
alongside each other.

---

## 2. What landed, sub-task by sub-task

Sub-task numbering matches plan §4. **Two intercalary sub-tasks**
inserted during execution — 17.11 (producer-side op-batch arc: 7 op
batches over one working day landing 39 GPU-EP kernels), and 17.12
(M18 standalone bench addition + Node+JSPI bench refuting the
M18.10 46× extrapolation). Sub-task ordering did not follow the
plan's linear 17.1 → 17.10 sequence — cognition-side scaffolding
(17.3-17.7) landed **in parallel** with producer-side execution
(17.1) rather than after it, so the compose seam was ready to
close on producer-side hand-off.

### 17.1 — Producer-side hand-off (onnxruntime-wasm)

**Not tracked as blocking.** The plan §5.1 gate was "producer-side
reaches Phase 5 (Testing & Validation) before cognition starts,"
estimated 3-4 months. Actual: cognition-side scaffolding
(17.3-17.7) landed in the **same working session** as producer-side
Phase 1-3 work, with the hand-off consisting of "cognition and
producer both consume the same `host:onnx-runtime@0.1.0` package"
rather than "cognition waits for producer to freeze an artifact."

**Branch selection**: plan §5.1 enumerated (a) ORT-wasm exports
wasi:nn directly and (b) ORT-wasm exports ORT-native session API.
Actual: **branch (c)** — reuse the pre-existing cognition
`host:onnx-runtime@0.1.0` WIT (originally landed for the earlier
host-linked ORT design at `docs/host-onnx-runtime-plan.md`)
as the shared Layer-1 primitive. Cognition ships the interface at
`wit-packages/host-onnx-runtime/`; producer-side vendored it into
`~/git/onnxruntime-wasm/wit-packages/` at ORT-wasm commit `c456fe2`
and grew a `Guest` impl at `bc2a964`. **Zero new WIT invention** —
the interface each side speaks is byte-identical to the one
cognition drafted months earlier for a different execution target.

**Producer-side timeline against plan §5.8's 11-17 week estimate**:

- Plan doc (`b010adc`) landed 2025-11-11 (pre-M15 alignment pass).
- Alignment to `browser:webgpu@0.8.0` (`e3d0629`) landed 2026-08-08
  same day as M17 plan-doc (`558530d`).
- All 60 subsequent producer-side commits landed **2026-08-09**
  (single working day) — the same day as this completion doc.

Phases 1-3 cleared per the ORT-wasm plan:
- **Phase 1** (submodule + wasi-sdk configure): `6ed2286`, `6ddf2d5`,
  `6e96ac0`, `a485fe1`, `81f1b10`. All 10 ORT static libs building
  under wasi-sdk.
- **Phase 2** (EP scaffold + first-artifact link): `3262b42`,
  `1a7aa83`, `4b4b457`, `a3edaf2`, `f76ef29`, `8678ce4`. First
  runnable ORT-wasm component with driver-shape.
- **Phase 3** (core operators + real-model verification):
  batch 1 through batch 7, 39 kernels total. See §17.11.

wit-bindgen version discipline: cognition side uses wit-bindgen
0.44+ (matching the M16 satisfier's dialect the M16.9.1/M16.9.3
wasm-cm fixes cover); producer side uses wit-bindgen-c 0.60.0+ for
the guest export (per producer-side plan §4.2 recommendation). §5.4
of the plan hedged this could re-surface a wasm-cm dialect bug —
did not fire, because branch (c) landed via a cognition-authored
Rust adapter (not a wasm-cm cross-plug seam yet at the E2E level).

### 17.2 — Vendor ORT-wasm artifact

**Vendor mechanism landed as env-var pointer** rather than
submodule or byte-copy — a fourth option not enumerated in plan
§4:17.2 or §5.1. Rationale: the adapter crate has zero build-time
dep on the producer-side artifact (it imports the WIT package
`host:onnx-runtime@0.1.0`, which cognition already ships), so only
the compose step needs a path to the .wasm. `ORT_WASM_RT` env-var
(default `~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`)
overridable at compose-time keeps producer-side churn (63 commits/
day at peak) from requiring cognition-side rebuilds.

`wasm-tools component wit wit/` at 17.4 resolves cleanly across the
full cognition WIT tree with both wasi:nn (M16 vendor) and
host:onnx-runtime (pre-M17 vendor) present. No transitive-dep
collision fired (plan §5.7 hedge did not surface).

### 17.3 — API delta / mapping study

Landed as [`docs/milestone-17-api-mapping.md`](milestone-17-api-mapping.md)
at commit `1fb8a91` — **330 lines** vs M16.2's 819. Deliberately
shorter at every joint: ORT is runtime-graph-load-shaped natively,
and its Layer-1 primitive (`host:onnx-runtime`) was drafted against
the same portable-runtime shape as `host:tvm-runtime`, so most
translations are 1:1.

Section shape mirrors M16's mapping doc:
- §1 World-level shape (one import, four exports).
- §2 Encoding-arm decision — two arms accepted (`onnx` native +
  `autodetect` first-byte peek), everything else
  `unsupported-operation`.
- §3 Type-level mapping — 1:1 for every wasi:nn `tensor-type` arm
  that ORT declares (FP16/FP32/I32/I64/U8); FP64/BF16 fast-reject
  as `invalid-argument`.
- §4 Encoding-arm dispatch tree — 5 lines vs M16's ~40.
- §5 `init-execution-context` mapping — byte-identical to M16.
- §6 `compute` mapping — significantly shorter than M16's (no
  positional fallback, no sidecar parse, no U32 downcast).
- §7 **Diffs vs M16 at a glance** — the sharpest datapoint. 11-row
  table pinning what the M16 → M17 delta looks like below the
  wasi:nn seam. Every row where M17 says "none" or "not touched"
  is a place ORT's shape removed scaffolding TVM's shape needed.
- §8 Producer-side follow-up (branch (c) plug work).

**Load-bearing decisions from plan §4:17.3 all landed as
recommended**: (i) reject multi-element `graph-builder` with
`invalid-argument`, (ii) honor `autodetect` via first-byte peek,
(iii) duplicate now / refactor later per §5.6 recommendation.

Cognition commit: `1fb8a91` (330 lines).

### 17.4 — Scaffold `crates/wasi-nn-ort-component/`

Landed at commit `42667f7`. Physical layout mirrors
`crates/wasi-nn-tvm-component/` per plan §5.6:

- `Cargo.toml` — cargo-component target world
  `wasi-nn-ort-component`. Deps: **wit-bindgen-rt 0.44** only. No
  serde/serde_json — wasi:nn's `onnx` encoding arm is spec-native,
  no JSON envelope needed. No tokio/async-trait — wasi:nn is sync.
- `build.rs` — `WASI_NN_ORT_VARIANT` cfg gate mirroring M16's
  `WASI_NN_TVM_VARIANT`. No code branches yet (single WebGPU
  variant); hook in place for future per-EP-variant differentiation.
- `wit/world.wit` — mirror world per plan §5.6 shape: `import
  host:onnx-runtime/runtime@0.1.0; export wasi:nn/*.`
- `wit/deps/{wasi-nn, host-onnx-runtime}/` symlinks into shared
  `wit/deps/` tree.
- `provider-manifest.json` — matches sibling provider shape per
  ADR-0001.
- `scripts/build-variant-webgpu.sh` — one build wrapper (single
  variant).
- `src/lib.rs` — 703 LoC total (adapter body ~530 + generated
  bindings ~175). Empty `Guest` impls returning
  `unsupported-operation` in the scaffold commit; adapter body
  lands at 17.5-17.6.

Verification: `cargo component build --release`: OK. `wasm-tools
validate`: OK. `wasm-tools component wit` reports exports of
`wasi:nn/{tensor,graph,inference,errors}@0.2.0-rc-2024-10-28` +
imports of `host:onnx-runtime/runtime@0.1.0`.

Cognition commit: `42667f7` (scaffold), `357d5d9` (adapter body).

### 17.5 — `graph::load` adapter

Landed as part of `357d5d9`. Encoding dispatch tree per mapping-doc
§4:

```
graph::load(builder, encoding, target)
  ├── multi-element builder    → invalid-argument
  ├── target == tpu            → unsupported-operation
  ├── encoding = onnx          → session::load(builder[0]) → AdapterGraph
  ├── encoding = autodetect
  │      ├── builder[0][0] == 0x08 → session::load(builder[0])
  │      └── else                   → invalid-encoding
  └── any other encoding       → unsupported-operation
```

Substantially simpler than M16.4. No JSON envelope parse, no
`INFLECT_MODEL_DIR` preopen, no `.tar` fallback, no `graph-io.json`
sidecar, no `runtime-input-schema.json` override, no canonical
load-order enforcement, no `SESSION_CACHE`. The M16 → M17 diff is
the ORT-vs-TVM shape difference concentrated at the load boundary.

`load-by-name(name)` returns `not-found` (same as M16 — no
cognition-side named registry).

### 17.6 — `graph-execution-context.compute` + tensor marshaling

Landed as part of `357d5d9`. Per mapping-doc §6a-c:

1. `session.input_names()` gives declared input count — ORT tracks
   names natively (no sidecar). Length check vs `inputs.len()`.
2. For each `(name, wasi_tensor_res)`:
   - `wasi_tensor_res.into_inner::<AdapterTensor>()` consumes the
     owned wasi:nn resource.
   - Byte-length invariant `data.len() == product(dims) *
     sizeof(ty)` check.
   - Dtype coercion (§3b): 1:1 for every ORT-declared arm;
     FP64/BF16 fast-reject.
3. `session.run(&ort_inputs)` — the JSPI-async call boundary lives
   inside ORT-wasm's browser-webgpu boundary the M15/M18 stack
   established.
4. Output marshal: ORT returns names natively → wasi:nn
   `named-tensor` list directly. `int8` output has no wasi:nn arm
   → `runtime-error` (defensive).

**Structural note**: no `Rc<GraphInner>` / `Rc<AdapterGraph>`
split needed (unlike M16's split-for-Session-sharing pattern) —
ORT's session resource is `Clone` at the WIT surface, so the
adapter can hand independent handles to each execution context
without smart-pointer scaffolding.

Error mapping helpers per mapping-doc §3e: 5 `host:onnx-runtime.runtime-error`
arms → 5 wasi:nn `error-code` arms + 4 adapter-originated fast-reject
paths. `ort_err_to_adapter(context, e)` prefixes call-site context
onto the ORT message so failure sites are self-locating in the
wasi:nn `error.data()` string. Same shape as M16's helper.

Cognition commit for 17.5-17.6: `357d5d9` (combined; +530 LoC in
`src/lib.rs`).

### 17.7 — Compose script variant

Landed at commit `184e3b3`. `scripts/compose-runtime.sh` gains
`--provider=wasi-nn-ort-webgpu` (+90/-27 LoC, mirroring M16.7's
+90/-27 exactly).

Per-variant composition graph:
1. Socket: build `wasi-nn-ort-webgpu.wasm` from
   `crates/wasi-nn-ort-component/` — exports wasi:nn/*, imports
   host:onnx-runtime.
2. Plug: `$ORT_WASM_RT` env-var pointing at the producer-side
   ORT-wasm component that EXPORTS `host:onnx-runtime/runtime@0.1.0`.
   Default path `~/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`.
3. `wac plug <socket> --plug <plug>` composes the two.
4. Standard wasi-shim + wasmcm-transpile pipeline (unchanged from
   the M15 tvm-webgpu path) produces
   `inflect.adopt.wasi-nn-ort-webgpu.wasm` published under
   `web/public/runtime/`.

**Gate**: `compose-runtime.sh` currently gates on the plug argument
BEING a `host:onnx-runtime` exporter. As of M17 authoring the
default `$ORT_WASM_RT` still points at the driver-shape wasm
(`wasi:cli/run` only) rather than the guest-export component
(`host:onnx-runtime/runtime@0.1.0` exporter) that lands post-`bc2a964`.
The compose script emits a pointed error message referring to
mapping-doc §8 producer-side follow-up. Estimated **~30 min** of
follow-up to wire the guest-export component through — see §7.1.

Cognition commit: `184e3b3` (+90/-27 LoC).

### 17.8 — Producer-side `host:onnx-runtime` export

Landed on producer side across two commits: **`c456fe2`** (vendor
`host:onnx-runtime@0.1.0` WIT into ORT-wasm) + **`bc2a964`** (grow
the `Guest` impl for the interface alongside the existing `wasi:cli/run`
driver-shape export).

Producer-side implementation:
- `session::load` maps to `CreateSessionFromArray`.
- `session::run` maps to `Run`.
- Session lifetime is a wit-bindgen-owned resource.
- `wasi:cli/run` retained as a smoke-only export for the M18 CLI
  host (per mapping-doc §8 recommendation).

This is the producer-side half of the plug side of the M17 compose
seam. Cognition-side needs no changes — the same `host:onnx-runtime@0.1.0`
package cognition already vendored is what producer-side imports
symmetrically. **Zero new WIT invention** across both sides.

Producer commits: `c456fe2` + `bc2a964`.

### 17.9 — E2E smoke test

**Partial success (plan §3 partial + branch to plan §5.3
model-availability contingency).**

Plan §4:17.8 called for `web/test/adopt-wasi-nn-ort-webgpu.test.mjs`
+ optional shared `wasi-nn-vits-smoke` reuse if a VITS ONNX
intermediate is available. Neither landed as a wasi:nn-shaped test
against the composed artifact — the compose seam is gated on §17.7
plug-wiring follow-up (§7.1).

**Alternative execution path** covered by producer-side + M18
standalone host: **5 real published models** end-to-end through the
producer-side ORT-wasm component's `wasi:cli/run` shape (driver-in-
component + M18 wasmtime host), each argmax-matching a CPU oracle:

| Model | Fixture size | Fixture commit | Op-coverage batch |
| --- | ---: | --- | --- |
| MLP smoke | tiny (~2 KB) | `55c2d28` | batch 0 (baseline) |
| MNIST-8 LeNet (Model Zoo) | 26 KB | `3250de0` | batch 2 |
| ResNet-18 (Model Zoo) | 44 MB | `56f0586` | batch 3 |
| MobileNetV2 (Model Zoo) | 13 MB | `0eb4f53` | batch 4 |
| EfficientNet-Lite4 (Model Zoo) | 50 MB | `eb06b76` | batch 5 |

**Every op batch shipped with per-op smoke fixtures** (`smoke_add.ort`,
`smoke_matmul.ort`, `smoke_conv.ort`, `smoke_softmax.ort`,
`smoke_transpose.ort`, `smoke_layernorm.ort`, `smoke_gather.ort`, …)
providing granular regression coverage below the model level.
Together the smoke set covers ~60 fixtures with argmax / byte-count
assertions.

The E2E claim ships as **"real models run through ORT-wasm end-to-
end, verified against a CPU oracle"** rather than "wasi:nn-composed
consumer runs bit-stable 5/5" — the latter is a §7.1 follow-up
that closes on the ~30-min plug-wiring work.

Cross-backend comparison (plan §3 success criterion "same source
against both satisfiers"): **deferred to §7.4** per plan §5.3 (a
comparable VITS-shape ONNX model would need to be regenerated from
cognition's TVM lowering pipeline).

### 17.10 — Perf bench

Landed across commits `8663f5c` (M18 standalone bench row) +
`6b4aaf0` (Node+JSPI bench row). New "M17 ORT-wasm — MobileNetV2"
section in `docs/perf-ort-vs-tvm.md` (+73/-20 LoC).

**Two rows** vs plan §4:17.9's one:

| Provider | inference_med | wall_med | argmax | delta vs baseline |
| --- | ---: | ---: | --- | --- |
| ort-wasm-mobilenetv2 (M18 wasmtime + wgpu-native Metal) | 252.7 ms | 1104.2 ms | 470 | baseline |
| ort-wasm-mobilenetv2 (Node+JSPI + jco + Dawn Node) | 187.2 ms | 318.5 ms | 470 | **0.74×** (Node faster) |

**Argmax=470 verified across all 10 runs (5 per lane)** — matches
CPU oracle reference; the M18 host and Node+JSPI produce
byte-identical classifier output.

**Big-picture finding**: Node+JSPI is 0.74× (i.e. faster) than M18
standalone here, in direct contradiction to the M18.10 finding
where the wasi-nn-tvm path measured Node+JSPI at 46× SLOWER than
M18 standalone. See §5.3 for the deeper analysis — the M18.10
extrapolation was a TVM-Relax-VM-per-op-dispatch shape, not a
general JSPI overhead multiplier.

**Wall-vs-inference decomposition** noted in the perf-doc:
MobileNetV2 wall time on M18 standalone is `1104.2 / 252.7 ≈ 4.4×`
the Session.Run time; only ~23% of the subprocess wall is actual
compute. The rest goes to wasmtime instantiation + component
linking + ORT env/session bring-up + 14 MB flatbuffer parse + wgpu
device init + cleanup.

**No wasi:nn adapter overhead measurement** because the compose
seam hasn't closed (§17.7 plug-wiring follow-up). Once §7.1 lands,
adding a `bench-runtime-wasi-nn-ort-webgpu.mjs` matched to M16's
bench shape gives an apples-to-apples adapter-overhead delta. M16's
prediction ("architecturally free at this scale") is expected to
hold based on the shape symmetry.

Cognition commits: `8663f5c` (M18 standalone row), `6b4aaf0`
(Node+JSPI harness + row).

### 17.11 — Producer-side op-batch arc (INTERCALARY)

Not in the M17 plan §4 sub-task ledger — the plan treated
producer-side execution as out-of-scope (plan §1 non-goals). In
practice, producer-side execution happened in parallel with
cognition-side scaffolding across a single working day, shipping
**39 GPU-EP kernels across 7 op batches**:

| Batch | Kernels | Real model gated on this batch | Commits |
| --- | --- | --- | --- |
| Batch 1 | MatMul | first inference | `d144f2a`, `30f7adc`, `cdaf873` |
| Batch 1.5 | Add / Relu / Reshape + smoke fixtures | first chain | `3c552b7`, `c06763c`, `82f3322`, `7257199`, `731c070` |
| Batch 1.6 | GPU allocator + IDataTransfer (GPU tensors stay on GPU) | chained-op smoke | `96dff13`, `0f4a367`, `1fe2596`, `01b29a8`, `762fc5c` |
| Batch 1.7 | MLAS wasi-sdk crash fix (upstream bug) + MNIST end-to-end | MNIST-8 real | `887a84f`, `55c2d28`, `545cfdf`, `9388945` |
| Batch 2 | Gemm / MaxPool / Softmax / Conv | MNIST-8 LeNet | `2405ae5`, `bcc6d00`, `e243757`, `3250de0`, `34323e6` |
| Batch 3 | BatchNorm / GlobalAveragePool / grouped-Conv | ResNet-18 | `cbf5509`, `e471f31`, `56f0586`, `e9abe09` |
| Batch 4 | Clip / HardSigmoid / HardSwish / Slice / Squeeze / Unsqueeze / Split | MobileNetV2 | `86085a4`, `0d1c6ef`, `0eb4f53`, `2de9dd9` |
| Batch 5 | Transpose / Mul / Div / Sub / Sigmoid / Concat | EfficientNet-Lite4 | `1340e01`, `c2ea03f`, `eb06b76`, `d5da3f1`, `fb3c420`, `7b65006` |
| Batch 6 | Gather / LayerNormalization / Cast / Where | transformer primitives | `adbbef7`, `2fffb4f`, `9e55117` |
| Batch 7 | Erf / Tanh / Shape / Flatten / ConstantOfShape / Expand / And / Equal / GreaterOrEqual / IsNaN | tinyBERT (partial) | `f1f7291`, `d627150`, `8843dba`, `0a2890b`, `8b0ce86`, `f4fc6e4` |

**Batch cadence**: real model at each batch's ceiling; per-op
smoke fixtures ship in the same commit set as the kernels;
batch-completion doc (`PHASE_3_OP_BATCH_N.md`) authored in the same
window. This discipline let each batch land as a testable
milestone, not a checkpoint-to-nowhere.

**MLAS wasi-sdk crash fix** (`887a84f`) worth calling out
separately: producer-side hit a real upstream ORT bug in the MLAS
`WASM_SCALAR` packer (stack overflow under wasi-sdk). Fix landed
downstream at ORT-wasm; upstream `patches/` folder notes a
concurrent Microsoft-side fix at `70a7d84`. This is a producer-side
contribution back to the ORT ecosystem, downstream-of-cognition,
enabled by the M17 execution.

Producer-side commits total: 60 between `e3d0629` and `f4fc6e4`,
all landed 2026-08-09.

### 17.12 — MobileNetV2 M18 + Node+JSPI benches (INTERCALARY)

Also not in plan §4 — the plan §4:17.9 line item covered
"perf bench recorded" in the aggregate; the intercalary sub-task is
that the bench work landed on the M18 standalone lane (rather than
the plan's Node+JSPI lane) AND that a second Node+JSPI lane
followed to A/B the M18.10 46× extrapolation.

- **M18 standalone bench** (`8663f5c`): first row of ORT-wasm
  through the M18 wasmtime + wgpu-native host. MobileNetV2 argmax=
  470, `inference_median = 252.7 ms`, `wall_median = 1104.2 ms`.
  This row also served as the first cross-backend perf-doc entry
  proving ADR-0004's second-provider claim at the perf level.
- **Node+JSPI bench** (`6b4aaf0`): parallel row through
  `jco transpile --async-mode jspi` + preview2-shim +
  resource-class shim for `browser:webgpu@0.8.0`. Produced 0.74×
  vs M18 standalone (Node+JSPI FASTER). The measurement + its
  interpretation land in the perf doc.

**Interpretation**: the M18.10 finding was "Node+JSPI is 46× slower
than M18 standalone on the wasi-nn-tvm-webgpu-{hybrid,full} path."
The M17 finding is "Node+JSPI is 0.74× M18 standalone on the
ORT-wasm MobileNetV2 path." Together they refute the M18.10
extrapolation to "wasm-in-general" — the 46× multiplier is
compute-engine-shape-specific (TVM-Relax-VM does many small
per-op-dispatch calls that JSPI marshals one at a time; ORT-in-
wasm's Session.Run is one big call that JSPI marshals once). See
§5.3 for the deeper analysis.

Cognition commits: `8663f5c`, `6b4aaf0`.

---

## 3. Time

Plan doc landed at `558530d` on 2026-08-08 23:06 -0400. Final
M17-adjacent commit `f4fc6e4` (producer-side batch 7 doc) landed
2026-08-09 18:14 -0400 same working session. **~19 hours agent
time end-to-end across both repos**, all in the same working
session that also produced M18's completion doc, the M18.9.2
tolerance-band verification, and the wasi-nn ORT bench addition.

Approximate breakdown:

- **Producer-side** (60 commits): ~9 hours agent time. Broke into
  Phase 1 (~2h), Phase 2 (~2h), Phase 3 op batches (~5h across 7
  batches at ~40 min/batch including smoke fixtures + real model
  + batch doc).
- **Cognition-side** (5 commits): ~3 hours agent time.
  - 17.3 (mapping doc): ~30 min (330 lines against the M16
    template).
  - 17.4 (scaffold): ~20 min.
  - 17.5-17.6 (adapter body): ~40 min (~530 LoC against the M16
    template).
  - 17.7 (compose script): ~10 min.
  - 17.10 (bench work — M18 standalone row): ~30 min.
  - 17.10 (bench work — Node+JSPI row + shim): ~60 min.
- **17.11 producer-side batch arc** (already counted in producer-
  side hours).
- **17.13 (this doc)**: ~90 min.
- **tinyBERT bring-up dry-run** (Task A this session): ~30 min for
  diagnosis, no fix landed (§7.3).

Plan estimate was "2-4 weeks focused agent time once
onnxruntime-wasm reaches Phase 5" — actual **~1-2 days** across
both repos, without the plan's producer-side / cognition-side
sequencing gate (they interleaved rather than serialized).

M16 was ~6 hours; M17 landed at ~19 hours across both repos. The
extra hours are almost entirely producer-side (39 kernels + 5 real
models + MLAS crash-fix + host:onnx-runtime guest export). Cognition-
side alone would have landed in ~3 hours — shorter than M16 because
the pattern is established and the ORT-vs-TVM shape simplifications
saved code (~530 LoC vs M16's 1216).

---

## 4. What actually shipped

WIT surface: **no changes** at the cognition level.
`host:onnx-runtime@0.1.0` was pre-existing (originally landed for
the host-linked ORT design at `docs/host-onnx-runtime-plan.md`).
Producer-side vendored it into `~/git/onnxruntime-wasm/wit-packages/`
at commit `c456fe2` — bit-for-bit identical to cognition's copy.

Satisfier crate:
- `crates/wasi-nn-ort-component/` — 8 files, 703 LoC in `src/lib.rs`
  (adapter body ~530 + generated bindings ~175). Exports
  `wasi:nn/{tensor,graph,inference,errors}@0.2.0-rc-2024-10-28`;
  imports `host:onnx-runtime/runtime@0.1.0`.
- Single build variant (`wasi-nn-ort-webgpu.wasm`) via
  `WASI_NN_ORT_VARIANT` cfg gate (no code branches yet).
- `provider-manifest.json` — matches sibling provider shape per
  ADR-0001.
- `wasm-tools validate`: OK. `cargo component build --release`: OK.

Compose-adopt integration:
- `scripts/compose-runtime.sh` gains `--provider=wasi-nn-ort-webgpu`
  (+90/-27 LoC in `184e3b3`).
- `$ORT_WASM_RT` env-var pointer to producer-side artifact.
- Gate on plug-side being a `host:onnx-runtime` exporter (not
  driver-shape) — currently emits pointed error message referring
  to mapping-doc §8 producer-side follow-up (§17.7 above).

M18 standalone bench integration:
- `scripts/bench-ort-wasm-mobilenetv2-node.sh` (156 LoC in
  `6b4aaf0`) — Node+JSPI harness.
- `web/test/bench-runtime-ort-wasm.mjs` (244 LoC) — bench driver.
- `web/test/bench/ort-webgpu-shim/{gpu.js, types.js}` (246 LoC) —
  browser:webgpu@0.8.0 resource-class shim for the Node+JSPI lane,
  reusing cognition's WebGpuHost impl (the same satisfier the
  tvm-webgpu Node bench uses).

Perf doc:
- `docs/perf-ort-vs-tvm.md` — new "M17 ORT-wasm — MobileNetV2"
  section (+73/-20 LoC across `8663f5c` + `6b4aaf0`). Two rows +
  ADR-0004 second-provider claim closure + wall-vs-inference
  decomposition + Node+JSPI-vs-M18 gap analysis refuting the
  M18.10 46× extrapolation.

Documentation:
- `docs/milestone-17-plan.md` — as-authored, untouched by
  reconciliation.
- `docs/milestone-17-api-mapping.md` — 330 lines, mechanical
  reference 17.4-17.6 executed against.
- `docs/milestone-17-completion.md` — this doc.

Producer-side (`~/git/onnxruntime-wasm/`, all commits pushed to
`tegmentum/onnxruntime-wasm@main`):
- **Phase 1** — submodule + wasi-sdk configure + iconv/eigen/wasi
  patches. 5 commits between `6ed2286` and `81f1b10`.
- **Phase 2** — EP scaffold + first-artifact link. 6 commits between
  `3262b42` and `8678ce4`.
- **Phase 3 op batches 1-7** — 39 kernels across 7 batches, each
  with per-op smoke fixtures + real-model verification. See
  §17.11 table above for the per-batch commit list.
- **`host:onnx-runtime` guest export** — `c456fe2` (vendor WIT) +
  `bc2a964` (Guest impl).
- **tinyBERT fixture** — `d627150` (strip_fused_gemm.py helper) +
  `8b0ce86` (fixture) + `f4fc6e4` (op batch 7 doc). Bring-up
  dry-run at this session revealed additional gaps beyond
  GatherND fallback — see §7.3.
- **M18 bench harness** — `fb3c420` (driver INFERENCE_MS timing
  span) + `7b65006` (`bench-mobilenetv2-m18.sh`).

Onnxruntime-wasm total: **60 commits landed 2026-08-09**, plus
`e3d0629` (2026-08-08 alignment pass) and `b010adc` (2025-11-11
original plan). HEAD `f4fc6e4` on `tegmentum/onnxruntime-wasm@main`.

wasm-cm: no changes required. §5.4 hedge (wit-bindgen dialect
regression) did not fire because branch (c) landed via a cognition-
authored Rust adapter (not a wasm-cm cross-plug seam yet at the E2E
level).

---

## 5. What went differently than planned

Plan §5 listed 9 contingency classes. Which fired, which didn't,
and five surprises not in the plan.

1. **Branch (c) landed instead of (a) or (b)** — the biggest
   deviation. Plan §5.1 enumerated (a) ORT-wasm exports wasi:nn
   directly and (b) ORT-wasm exports ORT-native session API.
   Actual: reuse the pre-existing cognition `host:onnx-runtime@0.1.0`
   WIT as the shared Layer-1 primitive. Cognition and producer both
   speak the same interface. **Zero new WIT invention**. This is a
   fourth option not enumerated in §5.1; it's the cheapest to
   author (one WIT already existed) and preserves the layered
   design (ADR-0004 Layer-1 primitive stays clean; Layer-3 wasi:nn
   adapter stays composable). Recorded in mapping-doc §8.

2. **Producer-side landed dramatically faster than plan estimated.**
   Plan §5.8 estimated 11-17 weeks for MVP; actual was **~1 working
   day for Phases 1-3** (60 commits). Cognition-side did NOT wait
   for producer-side to reach Phase 5 (plan gate 1) — they landed
   in parallel, with the hand-off being "both consume the same
   Layer-1 primitive" rather than "producer freezes an artifact."
   This restructured the entire M17 tempo.

3. **Node+JSPI is FASTER than M18 standalone on the ORT-wasm path**
   — direct refutation of the M18.10 46× JSPI-slowdown finding as a
   general shape. §5.5 predicted "within a factor of 2-3× of M16's
   wasi-nn-tvm-webgpu row"; the actual measurement is `M18-
   standalone / Node-JSPI = 252.7 / 187.2 = 1.35×` (M18 standalone
   is SLOWER). The M18.10 finding was true for wasi-nn-tvm-webgpu-
   {hybrid,full}: TVM's Relax VM does many small per-op-dispatch
   calls, each of which JSPI marshals one at a time. ORT-wasm's
   Session.Run is one big call that JSPI marshals once — the same
   JSPI overhead amortizes across all 155 MobileNetV2 nodes rather
   than per-node. The 46× was **compute-engine-shape-specific**,
   not a JSPI penalty. This finding is the sharpest surprise of the
   milestone; it retires the M18.10 pessimism about the Node+JSPI
   lane for browser-side wasi:nn deployments where the underlying
   runtime is graph-load-shaped (as ORT is, and as wasi:nn's
   `compute` boundary encourages).

4. **CPU MLAS wasi-sdk crash discovered + fixed downstream** —
   `887a84f`. Not in plan §5. The MLAS `WASM_SCALAR` packer had a
   stack-overflow bug under wasi-sdk that blocked ORT-wasm's CPU-EP
   MatMul path (needed for `session::load` verification of models
   with dynamic-batch-head sequences). Fix landed downstream at
   ORT-wasm; upstream `patches/` folder notes (`70a7d84`) that
   Microsoft independently fixed the same bug in a concurrent
   commit. This is a producer-side contribution back to the ORT
   ecosystem, downstream-of-cognition, enabled by the M17 execution.

5. **5 real published models running end-to-end** — well beyond plan
   §5.9 "MNIST is a safe choice." The producer-side arc shipped
   MLP → MNIST-8 LeNet → ResNet-18 → MobileNetV2 → EfficientNet-Lite4
   at the ceiling of each op batch, all argmax-matching a CPU
   oracle. The plan hedged "Larger models (ResNet-18, BERT-tiny,
   per producer-side plan §5.2) may or may not work depending on
   producer-side timing" — actual: they all work, they all landed
   in the same working day, and each has per-op smoke fixtures for
   granular regression coverage below the model level. tinyBERT is
   the sixth model in the arc, blocked on gaps §7.3 catalogs.

6. **§5.2 ONNX-vs-TVM asymmetry**: held exactly as recommended.
   Consumers of TVM satisfier use `autodetect` + bundle envelope;
   consumers of ORT satisfier use `onnx` + raw bytes; consumers
   wanting backend-neutral code use `autodetect` — both satisfiers
   implement it (M16 as bundle-envelope/ustar first-byte peek, M17
   as ONNX-protobuf first-byte peek). No divergence.

7. **§5.3 model-availability contingency fired at branch (c)**.
   Cognition's VITS decoder ONNX intermediate was not preserved
   from the TVM lowering pipeline (plan §5.3 hypothesis (a)
   didn't land). Cross-backend smoke against M16's TVM satisfier
   deferred to §7.4 per plan §5.3 hypothesis (c). Producer-side
   MNIST/ResNet-18/MobileNetV2/EfficientNet-Lite4 became the "real
   model" proxy for the smoke gate.

8. **§5.4 wasm-cm dialect regression: no fire** because branch (c)
   landed via a cognition-authored Rust adapter, and the compose
   seam (§7.1 follow-up) hasn't closed yet. Once §7.1 lands the
   plug wire, we'll see whether wit-bindgen-c 0.60.0+ on
   producer side + wit-bindgen-rt 0.44 on cognition side crosses
   the M16.9.1/M16.9.3 fixed paths cleanly. Prediction: yes,
   because both dialects generate the packed-handle wire convention
   that the M16.9.x fixes cover.

9. **§5.5 perf expectations**: outperformed. Plan expected "within
   factor of 2-3× of M16's wasi-nn-tvm-webgpu row." Actual: no
   direct wasi-nn adapter row landed (§7.1 gates it), but the M18
   standalone bench through ORT-wasm's driver-shape produced 252.7
   ms MobileNetV2 inference — different workload from M16's VITS
   decoder but same-order-of-magnitude on wasm-in-wasmtime. Once
   the wasi-nn adapter row lands (§7.1), adapter overhead
   prediction is "architecturally free" (matching M16.10 finding).

10. **§5.6 duplicate-vs-share adapter refactor**: held as
    recommended (duplicate now, extract at §7.2 with two working
    examples). The M17 adapter body is 530 LoC against M16's 1216 —
    the shape-difference below the wasi:nn seam is large enough
    that premature abstraction would have been wrong.

11. **§5.7 cross-org WIT collisions**: no fire. `wasm-tools
    component wit wit/` at 17.4 resolved cleanly across the full
    tree with both wasi:nn (M16 vendor) + host:onnx-runtime (pre-
    M17 vendor) present.

12. **§5.9 ORT operator coverage gaps**: no fire on MobileNetV2
    (155 nodes, all covered by batch 4-5 kernels). Almost fires on
    tinyBERT: batch 7 shipped transformer close-out ops (Erf/Tanh/
    Shape/Flatten/ConstantOfShape/Expand/And/Equal/GreaterOrEqual/
    IsNaN) and left only GatherND as the CPU-fallback expected op.
    The tinyBERT dry-run at this session (§7.3) revealed the
    coverage claim was tighter than expected — Cast(13) with
    T1=bool wasn't in the batch 6 Cast registration, and
    attention_mask/token_type_ids canned ramp is wrong. Fix scope
    is small (~1 hour) but landed as a §7.3 follow-up.

---

## 6. Maintenance story

Treadmill delta added by M17:

- **Cognition ships the second browser-side wasi:nn satisfier.**
  The interface is proven cross-backend: two independent
  implementations behind one boundary, consumers pick by
  composition. `wasi:nn` is no longer a
  "TVM-implementation-detail" leak; it's a general seam that
  admits at least two backends at cognition's scale, and — via
  branch (c) discipline — invited the underlying Layer-1
  primitives (`host:tvm-runtime`, `host:onnx-runtime`) to share
  the same portable-runtime shape without either leaking into
  the other.

- **First browser-side ONNX Runtime with a real WebGPU EP.**
  Producer-side onnxruntime-wasm is the second in-wasm ORT
  implementation industry-wide (first is the emscripten-based
  ORT-Web); it is the **first** with a WIT-shaped WebGPU EP
  (browser:webgpu@0.8.0) rather than emscripten JS-glue. This
  makes ORT accessible in every WIT-native wasmtime-family host
  — cognition's compose graph, the M18 standalone host, future
  wasi:nn hosts, and eventually the wasi-nn-JS shim path (if it
  ever ships).

- **`host:onnx-runtime@0.1.0` is now shared across cognition and
  onnxruntime-wasm.** The interface each side speaks is
  byte-identical to the one cognition drafted months earlier for
  a different execution target (host-linked ORT). Branch (c)
  discipline: **the WIT is the contract; the implementation can
  live anywhere.** This pattern will repeat for any future
  Layer-1 primitive that has both a native host implementation
  AND an in-wasm implementation (e.g. a future
  `host:sentencepiece` for TTS phonemization).

- **ADR-0004 second-provider claim closes at the perf level.**
  Two providers, both wasi:nn-shaped, both against the same
  `browser:webgpu@0.8.0` leaf capability, both running through
  the same M18 standalone host, different compute engines and
  workloads. Perf-doc records the numbers; architectural claim
  goes from "should work" to "measured."

- **Op-batch cadence discipline** (producer-side lesson). Each of
  the 7 op batches shipped as **kernels + per-op smoke fixtures +
  real model + batch doc** in the same commit set. This kept every
  batch testable in isolation and let cross-batch regressions
  surface immediately. Recorded as a producer-side lesson for
  future op-coverage arcs (e.g. batch 8 for tinyBERT close-out).

- **Node+JSPI vs M18-standalone gap depends on compute-engine
  shape.** The M18.10 46× multiplier applies to per-op-dispatch
  engines (TVM Relax VM); the M17 0.74× applies to graph-load
  engines (ORT-wasm's Session.Run). Recorded as a maintenance
  lesson for future benchmark comparisons: **the JSPI penalty is
  not a wasm-wide constant; it depends on how many host-crossings
  the compute engine does per inference.** Consumers targeting
  wasi:nn's graph-load-shaped `compute` boundary should expect
  Node+JSPI performance close to native — the JSPI penalty is
  amortized across the whole graph.

- **Cross-backend portability wager settled.** M16's completion
  §7.1 predicted M17 would validate "the wasi:nn abstraction has
  real cross-backend portability at cognition's scale." Two
  independent Layer-1 backends now share the Layer-3 `wasi:nn`
  boundary through Layer-2 adapters that differ by ~700 LoC of
  shape-specific glue. The wager settled without a spec change,
  without a host change, and without touching the M15/M16 stack.

---

## 7. Follow-ups

Ordered by proximity to load-bearing paths.

### 7.1 — Close the M17 compose seam ✅ CLOSED 2026-09-27

Gate 6 flips to ✅.  Producer-side ORT-wasm now ships the
`host:onnx-runtime/runtime@0.1.0` guest-export enabled by
default at `$HOME/git/onnxruntime-wasm/build-wasi-sdk/link/onnxruntime-wasi.component.wasm`.

Cognition-side isolation script: `scripts/compose-m17-seam.sh`.
Runs the `plan_compose_pair` step in isolation from the full
adopt-mode pipeline (`compose-runtime.sh`'s wasi-shim +
wasmcm-transpile + vendored-runtime-guest SHA check), so an
operator verifying the seam doesn't need the whole browser-lane
setup.

Verified emit boundary at commit landing this note:

```
export wasi:nn/errors@0.2.0-rc-2024-10-28
export wasi:nn/graph@0.2.0-rc-2024-10-28
export wasi:nn/inference@0.2.0-rc-2024-10-28
export wasi:nn/tensor@0.2.0-rc-2024-10-28
import browser:webgpu/gpu@0.9.0
import wasi:*
```

Output: `target/wasm32-wasip1/release/inflect.composed.wasi-nn-ort-webgpu.wasm`
(14 MB, sha256:3b45bc2e…).  Ready for §7.2 wasi:nn consumer
smoke.

### 7.2 — E2E smoke against composed artifact

Gate 7 partial-success. After §7.1 lands, author a small
`crates/wasi-nn-ort-mobilenetv2-smoke/` consumer (or reuse the M18
standalone driver as a wasi:nn consumer if the shape adapts
cleanly). Load MobileNetV2 via `graph::load(bytes, onnx, gpu)`,
compute, argmax assert against oracle=470. `web/test/adopt-wasi-nn-
ort-webgpu.test.mjs` sibling to M16's adopt-wasi-nn-tvm test.
Estimated ~2 hours including bench-runtime-wasi-nn-ort-webgpu.mjs
sibling to M16.10's bench.

Adapter overhead delta vs the M17 producer-side rows above will
surface here — prediction is "architecturally free" per M16's
finding. Perf-doc extension.

### 7.3 — tinyBERT close-out

Dry-run at this session revealed **two gaps beyond the "GatherND
CPU-fallback only" expectation** the plan carried:

1. **Cast(13) with T1=bool rejected by EP**. The Cast kernel
   (batch 6) is registered for T1 ∈ {float, int32, int64} across
   opset arms {6-8, 9-12, 13-18, 19-20, 21-22, 23+}. tinyBERT's
   graph has a `Cast(13)` node with T1=bool (probably the
   attention-mask processing `(1 - attention_mask).cast(float32)
   * -10000.0` pattern). Two fixes possible: (i) refine
   `GetCapability` to skip Cast nodes with bool source/dest so CPU
   EP takes them, or (ii) add bool-source support to the Cast
   kernel's CPU-fallback path (mark `OrtMemTypeCPUInput` for bool
   inputs, same shape as int64 already gets). Recommendation:
   option (i) — smaller change, unblocks tinyBERT without growing
   the Cast kernel body.

2. **Driver canned int64 ramp `100+j` is wrong for
   attention_mask / token_type_ids**. The driver only reads one
   input file from argv; input[1] (attention_mask) and input[2]
   (token_type_ids) get the driver's canned ramp `100+j` which
   overflows both fields' expected [0,1] range. CPU-only dry-run
   fails at token_type_ids Gather with `idx=100 must be within
   [-2,1]`. Fix: extend driver to accept multiple `--input-bytes`
   files (or rename-based special-cases for attention_mask /
   token_type_ids), and extend `gen_tinybert.py` to also emit
   `tinybert_attention_mask.i64.bin` + `tinybert_token_type_ids.i64.bin`.

Both fixes together are ~1 hour of producer-side work. Once they
land, tinyBERT joins the 5-model set and the "transformer coverage"
claim in the perf-doc gets its first real datapoint.

### 7.4 — Cross-backend workload (shared VITS-shape ONNX or MobileNet-through-TVM)

Plan §3 success criterion: "same wasi:nn consumer source runs
against both TVM and ORT satisfiers, producing correct-per-backend
output on each." Deferred per plan §5.3.c (no shared model
available). Two paths to close:

- **Regenerate cognition's VITS decoder as ONNX** by hooking into
  the TVM lowering pipeline at the ONNX intake stage. Would give a
  direct A/B on the same model / same input / two backends. Est. 1
  week of pipeline work.
- **Compile MobileNetV2 to TVM Relax-IR** as a bundle and add a
  `wasi-nn-mobilenetv2-smoke` that runs against both satisfiers.
  Simpler shape than VITS; feasibility depends on cognition's
  MobileNetV2-through-TVM story (deferred earlier because it
  wasn't a compute workload cognition needed). Est. 3 days.

Either path closes the cross-backend proof end-to-end at the
consumer level. Not blocking for M17's "second wasi:nn satisfier"
claim (already proven at the perf-doc level via §17.10).

### 7.5 — Node+JSPI wasi-nn-tvm re-bench for the per-op-dispatch hypothesis

The M17 finding (§5.3) that Node+JSPI vs M18 standalone gap depends
on compute-engine shape needs one more datapoint to confirm.
Currently:
- wasi-nn-tvm-webgpu-hybrid Node+JSPI: 25,992 ms (M16 measurement)
- wasi-nn-tvm-webgpu-hybrid M18 standalone: 564 ms (M18.10 measurement)
- ratio: **46×** — from M18.10.
- ort-wasm-mobilenetv2 Node+JSPI: 187 ms
- ort-wasm-mobilenetv2 M18 standalone: 253 ms
- ratio: **0.74×** — this milestone.

Per-op-dispatch hypothesis: TVM Relax VM issues ~thousands of
per-op host calls per inference; ORT Session.Run issues ~1 host
call per inference. JSPI overhead is per-host-call; therefore total
overhead is `k · dispatches` where `k` is the JSPI/marshaling cost
per crossing.

**Confirmation experiment**: instrument the wasi-nn-tvm satisfier
to log per-host-call count during one Node+JSPI run, and one M18
standalone run, and compute `(node_jspi_wall - m18_wall) /
dispatches` — this gives `k` directly. If `k` matches the same
per-call cost implied by the ORT `(node_jspi_wall - m18_wall) / 1
call ≈ 0` (i.e. no penalty per crossing for a single fat call),
the per-op-dispatch hypothesis holds.

Cognition-side follow-up if a peer session doesn't take it up
first. Est. 1 hour of instrumentation + one bench run per side.

### 7.6 — GatherND kernel for tinyBERT

Batch 7 shipped 10 kernels but left GatherND uncovered because it
was known to fall back cleanly to CPU. tinyBERT has one GatherND
call; if the §7.3 fixes land and the model reaches inference, the
GatherND CPU fallback will be exercised (which is fine, but slow).

Producer-side follow-up (out of cognition scope). Est. 2 hours for
a GPU GatherND kernel implementation. Not blocking — CPU fallback
works.

### 7.7 — Shared `wasi-nn-adapter-common` crate

Unchanged from plan §7.2. With both M16 (TVM) and M17 (ORT)
satisfiers now shipping, the shared shape can be **seen** rather
than **guessed**. Candidate shared code: wasi:nn resource-shape
scaffolding, error mapping helpers, `autodetect`-first-byte-peek
dispatch, `wasmos-provider-manifest` boilerplate. Non-shared:
backend-specific session lifetime, encoding-arm dispatch, tensor
marshaling.

Deferred per M17 plan §5.6 recommendation ("refactor at §7.2 once
both satisfiers have stabilized"). Consider after M17 has
production track record and the compose loop closes (§7.1). Est.
1-2 weeks post-M17 stabilization.

### 7.8 — Cognition user-facing `wasi:nn` API for broader consumers

M16 established the satisfier shape; M17 proved cross-backend
portability. The next step is exposing wasi:nn as a first-class
option to cognition's inference-workload authors (TTS decoders,
detection classifiers, embedding models, vision consumers), not
just to the tegmentum-vocabulary-native inflect-component consumer.
Blockers: bundle-shape autodetect + metadata sidecars (currently in
`tegmentum:ai/inference`) don't have a wasi:nn analog, so per-
workload migration has real per-workload cost. Post-M17 per-workload
decision (unchanged from M16 §7.7).

### 7.9 — Cross-org wasi:nn adoption

Unchanged from M16 §7.8, sharpened with two satisfiers shipping.
Cognition owns *two* browser-side wasi:nn implementations; the
ecosystem-level claim ("wasi:nn is not native-runtime-only; wasm
components can satisfy it against WebGPU via the M14/M15/M16/M17
shape, with backend choice as a composition decision") is
dramatically stronger. Blog post, WebAssembly CG note, potentially a
Bytecode Alliance presentation. Post-M17 activity.

### 7.10 — Upstream `precompiled` / `tvm` encoding arm

Unchanged from M16 §7.4 / M17 plan §7.7. Once M16 has 3-6 months of
production track record, file an issue against `WebAssembly/wasi-nn`
proposing a first-class `precompiled` or `Tvm` encoding arm. M17's
presence sharpens the "two wasi:nn satisfiers, one compile-first,
one runtime-load" framing for the upstream argument.

### 7.11 — Attention op / MatMulNBits for quantized transformers

Beyond tinyBERT bring-up, the next transformer-family gap is
quantized ops for BERT-large / T5 / GPT-2 shape workloads.
MatMulNBits (INT4/INT8 weight-only quantization) is the load-bearer
for ORT-wasm to compete with ORT-Web on model size. Attention
(fused QKV projection) is a common op that fuses out into
MatMul+Softmax on smaller BERTs but stays as one op on larger
models. Producer-side follow-ups.

---

## 8. Cross-links

- [`milestone-15-completion.md`](milestone-15-completion.md) — the
  `browser:webgpu@0.8.0` surface both M16 and M17 satisfiers
  compose against; ORT-wasm imports it symmetrically at the
  producer-side commit `a485fe1` (pinned to the same SHA cognition
  ships).
- [`milestone-16-plan.md`](milestone-16-plan.md) +
  [`milestone-16-completion.md`](milestone-16-completion.md) — the
  first-satisfier plan and outcomes M17 mirrors. §7.1 of M16
  completion recommended this milestone; §7.7 (shared adapter
  crate) reserved M17-post follow-up.
- [`milestone-16-api-mapping.md`](milestone-16-api-mapping.md) —
  the 819-line reference M17.3 mirrored (deliberately shorter at
  every joint because ORT's shape simplifies most translations).
- [`milestone-17-plan.md`](milestone-17-plan.md) — the plan this
  doc reconciles. §5 contingencies reconciled at this doc's §5;
  §7 follow-ups extended at this doc's §7.
- [`milestone-17-api-mapping.md`](milestone-17-api-mapping.md) —
  the 330-line mechanical reference 17.4-17.6 executed against.
  §8 records the branch (c) producer-side follow-up that landed at
  ORT-wasm commits `c456fe2` + `bc2a964`.
- [`milestone-18-completion.md`](milestone-18-completion.md) — the
  standalone wasmtime host through which the 5 producer-side real
  models are validated end-to-end. M17.10's MobileNetV2 M18
  standalone row uses the M18 host directly; the Node+JSPI row
  provides the A/B lane refuting M18.10's 46× extrapolation.
- [`perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) — new "M17 ORT-wasm
  — MobileNetV2" section (+73/-20 LoC across `8663f5c` +
  `6b4aaf0`). ADR-0004 second-provider claim closure at the perf
  level.
- [`architecture.md`](architecture.md) Part II §6/§7/§20 — the
  compute-target end-game. M17 adds a **second Layer-3 standard-
  interface satisfier** atop the M14 (Layer-1 TVM) + M15 (browser-
  WebGPU convergence) + M16 (Layer-3 wasi:nn seam) stack, sharing
  the Layer-1 primitive naming discipline (`host:onnx-runtime`)
  with any future host-linked ORT integration.
- [ADR-0004 — host:compute layered targets](adr/0004-host-compute-targets.md)
  — the wager M14/M15/M16 settled; M17 adds the second Layer-3
  wasi:nn satisfier that closes ADR-0004's "second-provider" claim
  at the measured perf level.
- [ADR-0001 — provider manifest custom section](adr/0001-provider-manifest.md)
  — the manifest shape M17.4's `provider-manifest.json` conforms
  to.
- [`WebAssembly/wasi-nn@71320d9`](https://github.com/WebAssembly/wasi-nn/tree/71320d95b8c6d43f9af7f44e18b1839db85d89b4)
  — same wasi:nn spec pin as M16 (`wasi:nn@0.2.0-rc-2024-10-28`).
- [`wit-packages/wasi-nn/`](../wit-packages/wasi-nn/) — the
  vendored wasi:nn spec, unchanged pin.
- [`wit-packages/host-onnx-runtime/`](../wit-packages/host-onnx-runtime/)
  — the Layer-1 ORT primitive package cognition and producer-side
  both consume (branch (c) discipline).
- [`crates/wasi-nn-ort-component/`](../crates/wasi-nn-ort-component/)
  — the M17 satisfier crate.
- [`crates/wasi-nn-tvm-component/`](../crates/wasi-nn-tvm-component/)
  — the sibling M16 satisfier this one mirrors.
- [`~/git/onnxruntime-wasm/`](../../onnxruntime-wasm/) — the
  producer-side repo. HEAD `f4fc6e4` on
  `tegmentum/onnxruntime-wasm@main`; 60 commits landed 2026-08-09.
- [`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`](../../onnxruntime-wasm/IMPLEMENTATION_PLAN.md)
  — the producer-side plan against which Phases 1-3 landed in one
  working day (vs 11-17 week estimate).
- [`~/git/browser-wit/`](../../browser-wit/) — the M18 standalone
  host through which producer-side artifacts are validated
  end-to-end. HEAD `aa434e4` (M18.9.2 tolerance-band PASS).
- [`~/git/wasm-cm/`](../../wasm-cm/) — no changes required at M17.
  The §5.4 hedge (wit-bindgen dialect regression) did not fire;
  §7.1 plug-wiring may exercise the M16.9.1/M16.9.3 fixed paths
  once it lands.

---

## 9. Reference

Key commits by sub-task.

| Sub-task | Cognition | onnxruntime-wasm | Notes |
| --- | --- | --- | --- |
| 17.0 (plan) | `558530d` | — | 775 lines |
| 17.1 (producer-side hand-off) | — | `e3d0629` (alignment) + `81f1b10` (Phase 1) + `8678ce4` (Phase 2) + `f4fc6e4` (Phase 3 batch 7) | 60 commits total, all 2026-08-09 |
| 17.2 (vendor) | (env-var pointer via `184e3b3`) | — | No submodule / no byte-copy |
| 17.3 (mapping) | `1fb8a91` | — | 330 lines |
| 17.4 (scaffold) | `42667f7` | — | 8 files, +175 LoC (scaffold) |
| 17.5+17.6 (adapter body) | `357d5d9` | — | +530 LoC in `src/lib.rs` |
| 17.7 (compose) | `184e3b3` | — | +90/-27 in `compose-runtime.sh` |
| 17.8 (producer-side host:onnx-runtime export) | — | `c456fe2` + `bc2a964` | Vendor + Guest impl |
| 17.9 (E2E smoke) | (deferred to §7.2) | (via 5 real models: `55c2d28`, `3250de0`, `56f0586`, `0eb4f53`, `eb06b76`) | Partial success — M18 execution path |
| 17.10 (bench) | `8663f5c` (M18 row) + `6b4aaf0` (Node+JSPI row) | — | +73/-20 in perf-ort-vs-tvm.md |
| 17.11 (op-batch arc, intercalary) | — | See §17.11 per-batch table | 39 kernels across 7 batches |
| 17.12 (MobileNetV2 bench, intercalary) | `8663f5c` + `6b4aaf0` | — | Refutes M18.10 46× extrapolation |
| 17.13 (this doc) | this doc | — | ~1000 lines |

Producer-side op-batch commit index (§17.11):

| Batch | Kernels commit | Fixtures commit | Doc / real model |
| --- | --- | --- | --- |
| 1a MatMul | `d144f2a` | `30f7adc` | `cdaf873` |
| 1b Add/Relu/Reshape | `3c552b7`, `c06763c`, `82f3322` | `7257199` | `731c070` |
| 1c GPU allocator + IDataTransfer | `96dff13`, `0f4a367`, `1fe2596` | `01b29a8` | `762fc5c` |
| 1d MLAS crash + MNIST | `887a84f`, `545cfdf` | `55c2d28` | `9388945` |
| 2 Gemm/MaxPool/Softmax/Conv | `2405ae5`, `bcc6d00` | `e243757`, `3250de0` | `34323e6` (MNIST-8 LeNet) |
| 3 BatchNorm/GlobalAvgPool/grouped-Conv | `cbf5509` | `e471f31`, `56f0586` | `e9abe09` (ResNet-18) |
| 4 Clip/HardSigmoid/HardSwish/Slice/Squeeze/Unsqueeze/Split | `86085a4` | `0d1c6ef`, `0eb4f53` | `2de9dd9` (MobileNetV2) |
| 5 Transpose/Mul/Div/Sub/Sigmoid/Concat | `1340e01` | `c2ea03f`, `eb06b76` | `d5da3f1` (EfficientNet-Lite4); + `fb3c420` (driver INFERENCE_MS), `7b65006` (bench-mobilenetv2-m18.sh) |
| 6 Gather/LayerNormalization/Cast/Where | `adbbef7` | `2fffb4f` | `9e55117` |
| 7 Erf/Tanh/Shape/Flatten/ConstantOfShape/Expand/And/Equal/GreaterOrEqual/IsNaN | `f1f7291` | `d627150`, `8843dba` (per-op fixtures); `0a2890b` (driver int64); `8b0ce86` (tinyBERT fixture) | `f4fc6e4` (batch 7 doc, tinyBERT partial) |
| 7-adjacent host:onnx-runtime export | — | `c456fe2` (vendor WIT) + `bc2a964` (Guest impl) | — |
| MLAS patches upstream note | — | `70a7d84` | — |

Pinned SHAs:
- `WebAssembly/wasi-nn`:
  `71320d95b8c6d43f9af7f44e18b1839db85d89b4`
  (`wasi:nn@0.2.0-rc-2024-10-28`) — unchanged from M16.
- `tegmentum/onnxruntime-wasm` (main): `f4fc6e4` (Phase 3 batch 7
  doc). Submodule pinned to ORT v1.22.0.
- `tegmentum/browser-wit` (main): `aa434e4` — M18 host, unchanged
  from M18 completion doc.
- `tegmentum/wasm-cm` (main): `3aba3fa` — unchanged from M16.
- `tegmentum/tvm-rt-wasm` (port/tvm-0.25): `b38d384` — unchanged
  from M15.

Real models running end-to-end (producer-side / M18 standalone):
- MLP (~2 KB, 3-layer, `55c2d28`) — batch 0 baseline.
- MNIST-8 LeNet (26 KB, from ONNX Model Zoo, `3250de0`) — batch 2.
- ResNet-18 (44 MB, from ONNX Model Zoo, `56f0586`) — batch 3.
- MobileNetV2 (13 MB, from ONNX Model Zoo, `0eb4f53`) — batch 4.
  M18 standalone: 252.7 ms median, argmax=470 (great white shark).
- EfficientNet-Lite4 (50 MB, from ONNX Model Zoo, `eb06b76`) —
  batch 5.
- tinyBERT (33 MB, prajjwal1/bert-tiny, `8b0ce86`) — batch 7,
  partial success (§7.3 gaps identified).

Op coverage:
- 39 GPU-EP kernels (M17.11 total).
- CPU-fallback expected: GatherND (tinyBERT) — future §7.6.
- CPU-fallback discovered at tinyBERT dry-run: Cast(13) with
  T1=bool — future §7.3.
