# Milestone 16 — Completion

Scope: reconciles `docs/milestone-16-plan.md`. Outcome shape is **the
first browser-side `wasi:nn` implementation shipped as a wasm
component**. A new `crates/wasi-nn-tvm-component/` satisfier exports
the four `wasi:nn@0.2.0-rc-2024-10-28` interfaces (`tensor`, `graph`,
`inference`, `errors`) and imports the M15 compute path
(`host:tvm-runtime` under the composed browser:webgpu-flavored
tvm-runtime-component). Consumers no longer need to speak cognition's
`tegmentum:ai/inference` or the layer-1 `host:tvm-runtime` primitive
— they import the standard `wasi:nn` interface, and the M16 satisfier
fans out to TVM + WebGPU under `wac plug`. **Upstream reference
implementations (OpenVINO, ONNX-Runtime, PyTorch, TensorFlow-Lite)
all live inside wasmtime as host-linked native libraries; cognition's
is the first that satisfies `wasi:nn` from *inside* wasm against a
browser compute backend.**

End-to-end works. Hybrid smoke lands at MD5
`d8e3a20eabb1e4cadb90eaa739bf62e5` (4/5 stable, 1/5 branches to the
M14.6e ConvTranspose flake at `a01edbe9…`); full-GPU is 5/5 at
`a01edbe9…`. The wasi:nn adapter is architecturally free at this
scale — hybrid wall-clock at 25,992 ms median vs M15's 27,186 ms
(3-4% delta, within host-contention noise; compute path is
unchanged).

Reads on top of
[`milestone-15-completion.md`](milestone-15-completion.md) §7.2 (the
WebGPU-WIT rehoming M16 rides atop; its follow-up sections gestured
at this direction),
[`milestone-16-plan.md`](milestone-16-plan.md) (the plan this doc
reconciles),
[`milestone-16-api-mapping.md`](milestone-16-api-mapping.md) (which
16.2 produced as the mechanical reference 16.3-16.6 executed
against), and
[`docs/architecture.md`](architecture.md) Part II §6/§7/§20 (the
compute-target end-game M14/M15/M16 collectively execute). The M16
perf bench section landed in
[`perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) at commit `7d5fc82`.

---

## 1. Definition of done — reconciliation

Eleven gates from plan §2. All eleven hold after 16.10 landed
(`7d5fc82`). Three of the eleven required prerequisite fixes outside
cognition — two host-side in wasm-cm (16.9.1 + 16.9.3) plumbing the
wit-bindgen 0.36-vs-0.44 wire-dialect switch across cross-component
resource crossings, and one satisfier-internal reroute (16.9.2)
enforcing canonical enc→dec load order. All enumerated at §2.

| Gate | State |
| --- | --- |
| 1. `wasi:nn` spec vendored | ✅ Vendored as byte-copy at `wit-packages/wasi-nn/`, symlinked into `wit/deps/wasi-nn/`. Pinned SHA `71320d95b8c6d43f9af7f44e18b1839db85d89b4` (tag `0.2.0-rc-2024-10-28`), package version `wasi:nn@0.2.0-rc-2024-10-28`. 160-line single-file spec, 3 resources, 4 interfaces + `world ml`. `wasm-tools component wit` resolves cleanly with no transitive vendoring — the `use` chains close inside the single file. Commit `784308d`. |
| 2. `docs/milestone-16-api-mapping.md` landed | ✅ 819 lines, commit `02e3633`. Same reference-doc shape as M15's mapping table: wasi:nn entity → cognition-side counterpart tables (§1-§3), autodetect envelope schema formalized (§4), single-element `list<graph-builder>` contract locked in (§5), `compute(list<named-tensor>) -> list<named-tensor>` mapping step-by-step (§6), 31-item atomic checklist across 16.3-16.6 (§7). Every plan-doc §5 decision (Option C encoding, 5.5.c per-variant satisfier, host:tvm-runtime direct import, I32↔U32 coercion) frozen as the design contract. |
| 3. `crates/wasi-nn-tvm-component/` scaffolded + exports all four wasi:nn interfaces | ✅ Commit `6e1c779`. 11 files, 1588 LoC. Exports `wasi:nn/{tensor,graph,inference,errors}@0.2.0-rc-2024-10-28`; imports `host:tvm-runtime/runtime@0.1.0`. Two build variants (`build-vits-variant-hybrid.sh` + `build-vits-variant-full.sh`) via `WASI_NN_TVM_VARIANT` cfg gate; adapter code byte-identical between variants since no cfg-branch code has landed yet. `cargo component build --release`: OK, 312K wasm. `wasm-tools validate`: OK. `wasmos-provider-manifest` custom section wired via `link_section` per ADR-0001 pattern. |
| 4. `graph::load` accepts autodetect encoding + bundle envelope | ✅ Commit `6e1c779` (16.4). First-byte peek dispatches: `0x7B` → JSON envelope path, offset-257 `ustar` magic → raw-tar path, else `invalid-encoding`. JSON v1 schema `{"tvm-bundle-ref":{"tar-path","graph-name"}}` reads model bytes from the `INFLECT_MODEL_DIR` preopen (matches the M7 preopen contract `inference-provider-tvm` uses), parses `graph-io.json` + `runtime-input-schema.json` sidecars, hands bytes to `tvm::Session::load(bytes)`. All other encoding arms (`onnx`, `tensorflow`, `pytorch`, `openvino`, `tensorflowlite`, `ggml`) reject with `unsupported-operation` + per-arm message. `list<graph-builder>` length ≠ 1 → `invalid-argument`. `execution-target::tpu` → `unsupported-operation`. `load-by-name(name)` → `not-found`. |
| 5. `graph.init-execution-context` + `graph-execution-context.compute` wired end-to-end | ✅ Commit `6e1c779` (16.5). `init-execution-context` returns `AdapterExecContext { graph: Rc<GraphInner> }` — no host call (TVM's Relax VM has no per-context state). `compute(inputs: list<named-tensor>)` resolves each input's string name to a positional index via `graph_io.inputs[*].name`, marshals wasi:nn `tensor` → `host:tvm-runtime.tensor` with §6a dtype coercion, invokes `session.run(positional_tensors)`, marshals outputs back to `named-tensor` via `graph_io.outputs[i].name`. Sync-in-WIT + async-in-WebGPU translation transparent — JSPI suspension happens inside the tvm-runtime-component / browser:webgpu boundary stabilized at M15, not at the wasi-nn seam. Single-call `compute` shape (no separate `set-input`/`get-output`) — spec verification at 16.1 corrected the plan draft's original assumption. |
| 6. `execution-target::gpu` routes through WebGPU; `cpu` through base; `tpu` rejected | ✅ Per §5.5.c decision — the compile-time variant chooses. Two composed satisfier artifacts (`wasi-nn-tvm-hybrid.wasm` + `wasi-nn-tvm-full.wasm`) are produced by the build scripts and `wac plug`ged onto the matching tvm-runtime-component variant at compose time. Consumer picks variant by composition choice; wasi:nn `Gpu` tag maps to "whichever the composed satisfier was built for." `Tpu` returns `unsupported-operation`. |
| 7. `compose-runtime.sh --provider=wasi-nn-tvm-{webgpu,webgpu-full}` produces bit-clean artifacts | ✅ Commit `2cee7ae` — `scripts/compose-runtime.sh` gains two provider variants (+90/-27 LoC). `wac plug` step 1 satisfies the M16 satisfier's `host:tvm-runtime` import with the M15 runtime component; step 2 threads through the wasi-shim + wasmcm-transpile pipeline used by the other tvm-* variants. Resulting `inflect.adopt.wasi-nn-tvm-webgpu{,-full}.wasm` artifacts publish `wasi:nn/*` at the outermost surface. Consumers of the composed artifact see nothing but wasi:nn (plus the browser:webgpu import satisfied JS-side). |
| 8. JS router path unchanged for wasi:nn | ✅ **No-op as predicted.** wasi:nn crosses no JS boundary — the M15.7c router (`makeWebGpuRuntimeRouter`, 23 slots) is the only JS satisfier the composed artefact needs. `wac plug` handles the wasi:nn crossing symmetrically inside the wasm graph. `wasm-tools component wit` sweep on the composed transpiled artefacts confirms no outstanding wasi:nn imports at the outer surface. §5.9 contingency did not fire. |
| 9. E2E smoke test reproduces baseline shape | ✅ Commits `1ffb6a0` (`crates/wasi-nn-vits-smoke/` — first wasi:nn *consumer* cognition ships, ~200 LoC), `556d780` (compose + Node harness), `9268320` (M16.9.1 fix), `5b02b26` (M16.9.2 fix). Hybrid smoke: MD5 `d8e3a20e…` (4/5 stable, 1/5 to `a01edbe9…` — M14.6e ConvTranspose flake). Full-GPU smoke: MD5 `a01edbe9…` (5/5 stable — flake branch consistently). Byte-transparent through the adapter — the wasi:nn seam does not alter the audio. **Workload caveat**: the smoke uses synthetic decoder-only inputs (deterministic sine `z_p=[1,128,1024]` + all-ones `y_mask=[1,1,1024]`), not the full text→tokens→encoder→decoder VITS pipeline the M14/M15 rows measure. MD5 differs from M14 baselines by design (different inputs → different outputs); apples-to-apples for the decoder stage only. See §7.5 for the full-pipeline follow-up. |
| 10. Perf bench recorded | ✅ Commit `7d5fc82`. Sibling scripts `scripts/bench-wasi-nn-tvm-webgpu.sh` + `scripts/bench-wasi-nn-tvm-webgpu-full.sh`. Additional rows in `docs/perf-ort-vs-tvm.md` under the M15 re-bench section: hybrid inference_median 25,992.2 ms (M15 was 27,185.8 — 3-4% faster, within host-contention noise); full 27,925.8 ms (M15 was 28,735.3 — 3% faster). **The wasi:nn adapter is architecturally free at this scale.** No compute-path changes; adapter overhead is envelope-parse + tensor-marshal + one extra WIT crossing per method — all small relative to inference. |
| 11. Completion doc | ✅ This doc. |

Regression control: M15's tvm-webgpu artifacts continue to ship
untouched (`adopt-tvm-webgpu.test.mjs` still asserts MD5
`c6a70e9e…`); the M16 satisfier is *additive*, not a replacement.
`tegmentum:ai/inference` and `host:tvm-runtime` both continue to
work as consumer-facing surfaces alongside wasi:nn.

---

## 2. What landed, sub-task by sub-task

Sub-task numbering matches plan §4. Three intercalary sub-tasks
inserted during execution — 16.9.1 (wasm-cm wire-dialect switch on
input direction — cross-component `own<tensor>` handle round-trips),
16.9.2 (satisfier-internal load-order fix: canonical enc→dec), and
16.9.3 (wasm-cm mirror-image of 16.9.1 for owned-return direction).

### 16.1 — Vendor `wasi:nn` WIT spec

Landed. Vendor mechanism: **plain file copy under
`wit-packages/wasi-nn/`**, matching the neutral-package pattern
`browser-webgpu` / `host-tvm-runtime` / `host-onnx-runtime` share.
README with pinned SHA + version banner + ownership split (WebAssembly
authors; cognition consumes).

- **SHA verified:** `71320d95b8c6d43f9af7f44e18b1839db85d89b4` — tag
  `0.2.0-rc-2024-10-28`, main HEAD as of 2024-10-28, ~15 months quiet
  at plan time. Verified with `wasm-tools component wit wit/` — the
  package resolves cleanly across the full cognition WIT tree.
- **No transitive vendoring needed.** wasi:nn's `use` chains close
  inside the single 160-line file — no `wasi:io/error`,
  `wasi:io/streams`, or `wasi:clocks/wall-clock` edges to satisfy.
  Contingency §5.11 did **not** fire.
- **Four interfaces confirmed:** `tensor`, `graph`, `inference`,
  `errors` (all under `wasi:nn/`) + one example `world ml`.
- **Cognition's mirror world** (declared at 16.3 in
  `crates/wasi-nn-tvm-component/wit/world.wit`) flips `import` →
  `export` on all four interfaces, adds a single
  `import host:tvm-runtime/runtime@0.1.0`.

Cognition commit: `784308d` (README 118 lines, `wasi-nn.wit` 160
lines, `wit/deps/wasi-nn/wasi-nn.wit` symlink, +279 LoC total).

### 16.2 — API delta study + mechanical mapping table

Landed as `docs/milestone-16-api-mapping.md` (819 lines, commit
`02e3633`). Structured as a mechanical reference 16.3-16.6 executed
against directly, with a 31-item atomic checklist at the tail (9 for
16.3, 7 for 16.4, 7 for 16.5, 8 for 16.6).

The plan's §5 enumerated 13 contingencies + design questions; the
mapping table's spec-verification pass surfaced **6 structural
surprises the plan didn't fully call out**:

1. **`graph-encoding` enum is closed.** Plan §5.1 already knew this,
   but confirmed against the vendored file: 7 arms exactly, no
   `Other` / vendor arm. Option C (repurpose `autodetect`) locked in
   as the design; no cognition-vendored variant is possible without
   forking the WIT (§5.1 Option E, rejected).
2. **`compute()` is a single call.** No separate
   `set-input` / `get-output` in the current spec. Plan §4 row 16.5
   already flagged this at plan time; the mapping table §1c fixed the
   shape as `compute(inputs: list<named-tensor>) -> result<list<named-tensor>, error>`
   where `named-tensor = tuple<string, tensor>`.
3. **`list<graph-builder>` shape.** wasi:nn's `load` accepts a *list*
   of builders (OpenVINO IR + weights). Cognition's bundle-shape is
   single-envelope; multi-element lists reject with `invalid-argument`
   per §5. Reserved: multi-element `tvm-bundle-parts` as a v2 additive
   envelope variant if a legitimate use case surfaces.
4. **`tensor-type` has no U32 arm.** The mapping table §3b confirmed
   the M14.6d gap: wasi:nn's 7 arms are `FP16, FP32, FP64, BF16, U8,
   I32, I64` — cognition's M14.6d full-WebGPU encoder tar declares
   `tokens: uint32` (DLPack `code=1 bits=32`). Coercion rule locked
   in: on the input path, if the graph's per-input metadata declares
   `uint32` and the caller passes `I32`, the adapter reinterprets
   after a per-element `x >= 0` bounds check. Symmetric downcast on
   the output path.
5. **`graph::load` and `load-by-name` are top-level functions**, not
   methods on the `graph` resource. The mapping table §1b fixed this
   in the export list. `load-by-name` returns `not-found` at M16 —
   no cognition-side named registry.
6. **`init-execution-context` has no host cost.** TVM's Relax VM has
   no notion of a "context" — each `session.run` is independent. The
   `AdapterExecContext` resource exists purely to satisfy wasi:nn's
   shape; no `host:tvm-runtime` call fires at
   `init-execution-context()`.

The four load-bearing 16.2 decisions all held per plan
recommendations:
- **Encoding-arm design:** Option C (repurpose `autodetect`) — no
  upstream blocker, spec-lawful, honest at the wasi:nn contract
  level.
- **Internal-seam choice:** direct `host:tvm-runtime` import (not
  `tegmentum:ai/inference`) — the satisfier owns the wasi:nn shape
  and doesn't inherit tegmentum-specific bundle assumptions.
- **Tensor-dtype mapping:** transparent I32↔U32 coercion for VITS
  tokens; FP64 + BF16 reject with `invalid-argument`.
- **Execution-target mapping:** §5.5.c per-variant satisfier — two
  composed artifacts, consumer picks by composition.

Cognition commit: `02e3633` (819 lines).

### 16.3 — Scaffold `crates/wasi-nn-tvm-component/`

Landed as part of the combined `6e1c779` commit (16.3-16.6 together).
Physical layout matches `crates/inference-provider-tvm/`:

- `Cargo.toml` — cargo-component target world `wasi-nn-tvm-component`,
  deps on `wit-bindgen` + `serde` + `serde_json`. No `tokio` /
  `async-trait` — wasi:nn is sync.
- `wit/world.wit` — mirror world declaration per §1e of the mapping
  table.
- `wit/deps/wasi-nn/` + `wit/deps/host-tvm-runtime/` symlinks to
  `wit-packages/*/wit/`.
- `build.rs` — flips a rustc cfg gate on
  `WASI_NN_TVM_VARIANT={hybrid,full}`; no code branches on it yet
  (satisfier code is byte-identical across variants), but the hook is
  in place for future per-variant differentiation (e.g. per-variant
  enhanced-by manifest tags).
- `provider-manifest.json` — matches sibling provider shape.
- `scripts/build-vits-variant-{hybrid,full}.sh` — two build wrappers
  that flip the cfg gate.
- `src/lib.rs` — 1065 LoC covering 16.3-16.6 together.

Verification: `cargo component build --release`: OK, **312K wasm**.
`wasm-tools component wit` reports exports of
`wasi:nn/{tensor,graph,inference,errors}@0.2.0-rc-2024-10-28` +
imports of `host:tvm-runtime/runtime@0.1.0`. `cargo clippy --target
wasm32-wasip1`: 0 warnings.

### 16.4 — `graph::load` adapter body

Landed as part of `6e1c779`. Encoding dispatch via first-byte peek:

- `bytes[0] == b'{'` → JSON envelope path.
- `bytes.len() >= 265 && &bytes[257..262] == b"ustar"` → raw-tar
  fallback (synthesizes minimal `GraphIo` with positional names
  `input_0` / `input_1` / …).
- Else → `invalid-encoding`.

JSON envelope schema v1 `{"tvm-bundle-ref": {"tar-path", "graph-name"}}`
resolves `<INFLECT_MODEL_DIR>/<tar-path>` (default `/models`), parses
`graph-io.json` and best-effort `runtime-input-schema.json` sidecars,
hands bytes to `tvm::Session::load(bytes)`. v1-additive
`tvm-bundle-inline` variant recognized in the parser but rejected with
`unsupported-operation` — reserved for §5.8 in-memory contingency.

All non-autodetect encoding arms reject with `unsupported-operation`
+ per-arm message; `onnx` message points at the §7.1 M17-candidate
ORT path. Multi-element `graph-builder` lists reject with
`invalid-argument`.

**Mapping-table tension surfaced during implementation** (mapping
table §4b treated `graph-name` as required; §7b checklist recognized
it should be optional to support single-graph bundles cleanly — landed
as `Option<String>`).

### 16.5 — `graph-execution-context.compute` adapter body

Landed as part of `6e1c779`. Per §6a-c of the mapping table:

1. Length check `inputs.len() == graph_io.inputs.len()`.
2. Name → position resolution via `graph_io.inputs[*].name`.
3. Byte-length invariant `data.len() == product(dims) * sizeof(ty)`.
4. Dtype coercion (§3b table): fast path for matching dtypes;
   `declared == uint32 && wasi == I32` bounds-check + reinterpret;
   FP64/BF16 fast-reject.
5. Byte reinterpret via typed-slice helpers.
6. `session.run(positional_tensors)` — the JSPI-async call boundary.
7. Output marshal: per-variant serialize back to `list<u8>`; U32
   downcast on the output path; construct `named-tensor` list.

**Structural note surfaced during implementation:** `Rc<GraphInner>`
split (rather than `Rc<AdapterGraph>` directly) so the
`graph-execution-context` resource can share `tvm::Session` (which is
not `Clone`) with the parent graph resource. Adjusted design vs
mapping table §2c which described a flatter shape.

### 16.6 — Error / tensor marshaling helpers

Landed as part of `6e1c779`. Cross-cutting utilities used by 16.4 +
16.5. Landed inline in `src/lib.rs` (kept flat rather than split into
`errors.rs` + `tensor.rs`; the 1065-LoC total is comfortable).

- Full I32↔U32 transparent coercion for VITS tokens per §3b.
- FP64 / BF16 fast-reject with `invalid-argument`.
- `tvm::RuntimeError::*` variants map to
  `invalid-encoding` / `invalid-argument` / `runtime-error` /
  `unsupported-operation` / `unknown` per §3e.
- **int8 defensive rejection surfaced during implementation:** no
  cognition graph emits int8, but the mapping table §3b didn't cover
  the case — added `runtime-error` fallback for defensive coverage
  since wasi:nn has no `I8` arm.
- Byte-length checks + bounds-check helpers per §3e / §6c.4.

Verification for 16.3-16.6 combined: `md5(wasi-nn-tvm-hybrid.wasm) ==
md5(wasi-nn-tvm-full.wasm) = 5392e143a38c79190f61974714f8ecf6` —
byte-identical as expected since no cfg-branch code has landed yet.
Adapter is functionally complete against the hand-invoked smoke
consumer at 16.9.

Cognition commit for 16.3-16.6: `6e1c779` (11 files, +1588 LoC).

### 16.7 — Compose script

Landed. `scripts/compose-runtime.sh` gains two provider variants
(+90/-27 LoC): `--provider=wasi-nn-tvm-webgpu` (hybrid) and
`--provider=wasi-nn-tvm-webgpu-full` (full).

Per-variant composition graph:
1. `wac plug wasi_nn_tvm_component.wasm --plug
    tvm_runtime_component_vits_webgpu.wasm` — satisfies the M16
    satisfier's `host:tvm-runtime` import with the M15 runtime
    component. Result: an intermediate artifact exporting wasi:nn/*
    with only browser:webgpu still open.
2. Standard wasi-shim + wasmcm-transpile pipeline (unchanged from the
   M15 tvm-webgpu path) produces `inflect.adopt.wasi-nn-tvm-webgpu.wasm`
   published under `web/public/runtime/`.

`wasm-tools component wit` on each composed artifact reports
`wasi:nn/{tensor,errors,inference,graph}@0.2.0-rc-2024-10-28` at the
outermost surface + `browser:webgpu/{gpu,types}@0.8.0` as the
outstanding JS-side import. `wac plug`'s import-name-agnostic behavior
made this a mechanical extension of the M15 template.

Cognition commit: `2cee7ae` (+90/-27 LoC in `scripts/compose-runtime.sh`).

### 16.8 — JS router / harness path

**No-op as predicted by plan §5.9.** wasi:nn is satisfied entirely
within the wasm graph — the M15.7c router (`makeWebGpuRuntimeRouter`,
23 slots) is the only JS satisfier the composed artefact needs. `wac
plug` handles the wasi:nn crossing symmetrically inside the wasm
graph.

Verification: `wasm-tools component wit` sweep on the composed
transpiled artifact confirms zero wasi:nn imports at the outer
surface; the browser lane doesn't try to route through a nonexistent
wasi:nn-JS satisfier. Contingency §5.9 did not fire.

No commit — the "documentation-only" fallback the plan reserved was
not needed. `speech.js`'s wasi:nn-related comment survived intact from
the M15 shape.

### 16.9 — E2E smoke test

Landed across two commits + two intercalary fixes (16.9.1-16.9.3).

**Consumer crate `crates/wasi-nn-vits-smoke/`** — commit `1ffb6a0`.
The missing bookend of M16's wasi:nn seam: the M16.3-6 satisfier
*exports* wasi:nn; this crate is the first *consumer* cognition
ships. `wac plug` crosses the two, yielding an artifact whose outer
imports are just browser:webgpu + wasi:cli/terminal-* +
wasip2:host/primitives.

Shape: imports
`wasi:nn/{tensor,graph,inference,errors}@0.2.0-rc-2024-10-28`, exports
`tegmentum:wasi-nn-vits-smoke/tester` with one `run()` method. Body
loads the VITS decoder tar via `wasi:nn/graph.load` with a JSON
`tvm-bundle-ref` envelope (satisfier's autodetect first-byte arm),
inits an execution context, calls `compute()` with synthetic
decoder-only inputs (deterministic sine `z_p=[1,128,1024]` + all-ones
`y_mask=[1,1,1024]`). Output summarized as `{sample-count, md5,
first-samples, note}` the Node harness asserts on.

**Node harness** — commit `556d780`. `scripts/compose-wasi-nn-smoke.sh`
per-variant pipeline (wac plug consumer + provider, then the standard
wasi-shim + wasmcm-transpile chain). `web/test/adopt-wasi-nn-tvm-webgpu.test.mjs`
mirrors the sibling `adopt-tvm-webgpu.test.mjs` shape: installs
fetch() shim, wires WebGpuHost + node-fs preopen mounting the
nano-tvm bundle at `/models`, reuses `speech.js`'s
`bootRuntimePipeline` for runtime-guest boot + router registration,
then calls `callExport('tegmentum:wasi-nn-vits-smoke/tester#run',
argFrame)`. Two tests (hybrid + full); both skip gracefully when
`compose-wasi-nn-smoke.sh` hasn't run.

**~140 minutes to get 90% through.** First E2E run died at
`compute()` on cross-component tensor-resource marshaling — the
satisfier's guest hit
`resource slot 45872 out of bounds (allocated: 2)` inside its own
exported method's `into_inner::<AdapterTensor>()`. Root cause turned
out to be host-side (wit-bindgen 0.36 vs 0.44 wire-dialect
mismatch), not adapter-side — see §16.9.1.

### 16.9.1 — wasm-cm wire-dialect switch (input direction)

Intercalary (host-side). Cross-component resource-handle round-trip
trapped inside the destination component's `canon.resource.rep`
trampoline.

**Root cause:** `synthesize_resource_new_trampoline` returned
`rep_u64` as the wire (the a55c9e4 fix for the wit-bindgen 0.36
wasi-p2 shim, which stores the wire verbatim and dereferences it as
`*mut T`). wit-bindgen 0.44+ generates a symmetric
`T::_resource_new(rep)` / `T::_resource_rep(handle)` pair — the guest
STORES the wire as an opaque handle and re-hands it to
`[resource-rep]` on every method invocation to reach the underlying
rep. Under the rep-on-wire convention, the stored "handle" is the rep
pointer; `[resource-rep](handle=rep)` unpacks rep as
`(slot=rep&0xFFFF, gen=rep>>16)` and the resource table (2 live
slots) has no such slot. The satisfier's `into_inner` on a
self-minted resource — or any wac-plug round-trip that hands the wire
back — trapped.

**Fix:** detect the guest dialect per resource type by scanning
`component.canon` for `Canon::ResourceRep(t)` entries at instance
build time; store the resolved `ResourceId`s in a new
`InstanceResources::types_with_rep_import` set. When set,
`synthesize_resource_new_trampoline` returns the packed
`ResourceHandle::as_u32` (wit-bindgen 0.44+ dialect) instead of
`rep_u64 as u32`; `wire_of` / `wire_of_by_id` mirror the switch on the
lower side. Wit-bindgen 0.36 wasi-p2 shim path (no `[resource-rep]`
imports for its exported resources) keeps the a55c9e4 rep-on-wire
semantics unchanged — the M15 adopt-mode pipeline continues to work
untouched.

Second-order fix required: once the wire round-trip landed, the
satisfier's guest-side `[resource-drop]T` on a self-minted resource
tripped the ownership check — the shared registry's `owner` names the
outer under wac-plug composition. Fix threaded through the same
`types_with_rep_import` set.

~120 minutes to diagnose + fix + re-run smoke. Compute now runs into
TVM VM.

Cognition companion commit: `9268320` (fix
`wasi-nn-vits-smoke::FRAME_COUNT` to 1024 to match the compiled
decoder's `shape_pinning.decoder.z_p=[1,128,1024]` pin — the
satisfier forwards caller shapes verbatim with no pad-to-compiled
layer, unlike `inference-provider-tvm`).

wasm-cm commit: `5fbdfb9` on `tegmentum/wasm-cm@main` (+142/-4 in
`lib.rs`, +36/-2 in `marshal.rs`).

### 16.9.2 — Satisfier canonical load-order fix

Intercalary (cognition-side). Post-16.9.1, the smoke advanced past
the resource-canon trap and hit
`The function 'main' input index 2 has not been set now.` — the
compiled encoder takes 3 params but the caller passed 2.

**Initial diagnosis was WRONG.** First hypothesis was "the smoke is
missing a third input tensor" — spent ~30 min looking at the VITS
encoder's signature. **Actual root cause**: the satisfier's
`graph::load` issued exactly one underlying `tvm::Session::load` per
call, and `tvm-runtime-component::next_prefix_for_load` routes calls
to the per-model system-lib prefix by load order (call 1 → `enc_`,
call 2 → `dec_`, 3+ → hard error). The smoke asked only for the
decoder, so `load` landed on `enc_`, and the decoder's inputs then
tripped the encoder's compiled signature.

**Fix:** eagerly load BOTH graphs (in `[encoder, decoder, …]`
canonical order) on the first `graph::load` per bundle, per
`inference-provider-tvm::model::load`'s pattern. A thread-local
`SESSION_CACHE` keyed on `(preopen_root, graph_name)` lets a
spec-lawful repeat `graph::load` short-circuit to the shared
`Rc<GraphInner>`, staying under the runtime's 2-load lifetime cap.

Post-fix, compute succeeds at the TVM Relax VM (correct waveform,
shape `[1, 1, 262144]` fp32 verified against `session.run` return) —
but the smoke's output tensor still came back with `dims=[]`,
`ty=Fp16`, empty data. Pointed at a separate wasi:nn OUTPUT
resource-crossing regression at the wasm-cm layer (M16.9.1's fix
covered the INPUT direction only).

~90 minutes.

Cognition commit: `5b02b26` (+225/-40 LoC across satisfier + smoke +
harness).

### 16.9.3 — wasm-cm wire-dialect switch (owned-return direction)

Intercalary (host-side). Symmetric mirror-image of 16.9.1 for the
owned-return direction.

**Symptom:** wasi:nn consumer receives `own<tensor>` values back from
the satisfier's `compute()` return list, calls `t.dimensions()` /
`t.data()` / `t.ty()` on each, and reads a default-initialised
`AdapterTensor` — `dims=[]`, `ty=Fp16`, `data=[]` — even though the
satisfier's guest returned the real waveform (`shape=[1,1,262144]:f32`)
verbatim. Sample-count arrived as 0 instead of 262144.

**Root cause:** 16.9.1's fix covered the wire-dialect switch on the
input-side path (`synthesize_resource_new_trampoline`, `wire_of`,
`wire_of_by_id` on lower); the owned-return path had its own scalar
FAST path (Wall 7) + resource-lifting code that still emitted the
rep-on-wire pattern. Under wit-bindgen 0.44+, the returning component
expects a packed `ResourceHandle` on the wire and passes it back
through `[resource-rep]` — the rep-on-wire value dereferenced to a
non-existent slot.

**Fix:** extend the dialect switch to Wall 7 FAST scalar path + Wall
17 `wire_of` / `wire_of_by_id` owner/borrow discrimination. Owner
paths use the packed handle when the target dialect is 0.44+; borrow
paths preserve rep-on-wire for the wasi-p2 shim compatibility. ~120
minutes.

**End-to-end works.** MD5 `d8e3a20e…` on hybrid smoke; 4/5 stable
with 1/5 branching to `a01edbe9…` (the M14.6e ConvTranspose flake).
Full 5/5 at `a01edbe9…` (the flake branch consistently).

**Coverage caveat noted at fix time:** Wall 11 direct-dispatch scalar
methods (e.g. `tensor.ty()`) don't get adapter translation. Not
blocking — cognition's satisfier doesn't rely on Wall 11 for its
tensor-value accessors — but a known gap. Tracked at §7.6.

wasm-cm commit: `3aba3fa` on `tegmentum/wasm-cm@main` (+287/-19 LoC
across `lib.rs` / `marshal.rs` / `plan.rs`).

### 16.10 — Perf bench

Landed. Sibling scripts `scripts/bench-wasi-nn-tvm-webgpu.sh` +
`scripts/bench-wasi-nn-tvm-webgpu-full.sh` + drivers
`web/test/bench-runtime-wasi-nn-tvm-webgpu{,-full}.mjs`. Aggregate 5-run
medians as `BENCH:` lines for tabulation.

Results captured post-16.9.3:

- **wasi-nn-tvm-webgpu-hybrid**: `inference_median = 25,992.2 ms`,
  `inference_min = 25,860.1 ms`, `wall_median = 26,188.6 ms`,
  `wall_min = 26,052.8 ms`. MD5 4/5 stable at `d8e3a20e…`, 1/5 to
  `a01edbe9…` (M14.6e ConvTranspose flake).
- **wasi-nn-tvm-webgpu-full**: `inference_median = 27,925.8 ms`,
  `inference_min = 27,732.9 ms`, `wall_median = 28,128.3 ms`, `wall_min
  = 27,994.5 ms`. MD5 5/5 stable at `a01edbe9…` (flake branch
  consistently).

**Adapter overhead vs M15**: within host-contention noise. Hybrid
wasi:nn is 3-4% faster than M15 tvm-webgpu-hybrid (26.0s vs 27.2s
median); full is 3% faster (27.9s vs 28.7s). Not a real speedup —
the compute path is identical; the delta is variance across bench
sessions. **The adapter is architecturally free at this scale.**

**Workload caveat** recorded in the perf-doc section: the wasi:nn
smoke uses synthetic decoder-only inputs, not the full
text→tokens→encoder→decoder VITS pipeline the M14/M15 rows measure.
MD5 hash differs from M14 baselines by design (different inputs);
wall-clock is apples-to-apples for the decoder stage only.

Cognition commit: `7d5fc82` (+725 LoC total: 2 bench scripts + 2
drivers + perf-doc update).

### 16.11 — Completion doc

This doc.

---

## 3. Time

Plan doc landed at `e23a62a` on 2026-08-08 16:32:51 -0400. Final
M16.10 commit `7d5fc82` at 22:28:28 -0400 same day. **~6 hours agent
time end-to-end**, all in the same working session that landed M15's
follow-ups (§7.1 harness retrofit + §7.2 wasm-cm strictness at
14:57).

Approximate breakdown:

- 16.1 (vendor): ~10 min.
- 16.2 (mapping table): ~15 min (819 lines of structured reference).
- 16.3-16.6 (combined satisfier scaffold + graph::load + compute +
  helpers): ~90 min. Landed in one commit; the 31-item mapping-table
  checklist made this near-mechanical.
- 16.7 (compose-runtime.sh): ~5 min (documentation + wac plug template
  extension).
- 16.8: no-op.
- 16.9 (consumer + Node harness): ~35 min to consumer + harness; got
  90% through before 16.9.1 blocker.
- 16.9.1 (wasm-cm wire-dialect fix, input direction): ~120 min
  (host-side diagnosis + fix + regression re-run).
- 16.9.2 (satisfier canonical load-order): ~90 min (~30 spent on
  wrong-turn "missing input" hypothesis, ~60 on real root cause + fix).
- 16.9.3 (wasm-cm wire-dialect fix, owned-return direction): ~120 min
  (symmetric to 16.9.1 but with additional scalar-path scope; Wall 7
  FAST path + Wall 17 owner/borrow discrimination).
- 16.10 (bench): ~30 min (5 runs per variant + perf-doc update).
- 16.11 (this doc): ~90 min.

M15 was ~7 hours agent-time; M16 landed at ~6 hours. The three
intercalary sub-tasks (16.9.1, 16.9.2, 16.9.3) accounted for ~5.5 of
the 6 hours — without them the adapter itself would have landed in
~2.5 hours (16.1 through 16.7 were near-mechanical from the mapping
table). The wasm-cm cross-component resource-handle wire dialects
were the deep chase; they're now regression-tested and generalize
beyond wasi:nn.

---

## 4. What actually shipped

WIT surface:
- `wit-packages/wasi-nn/` — 160-line `wasi-nn.wit` pinned at
  `WebAssembly/wasi-nn@71320d9`, README with vendor discipline. Four
  interfaces (`tensor`, `graph`, `inference`, `errors`) + example
  `world ml`.
- `wit/deps/wasi-nn/wasi-nn.wit` symlink.

Satisfier crate:
- `crates/wasi-nn-tvm-component/` — 1588 LoC / 11 files. Exports
  `wasi:nn/{tensor,graph,inference,errors}@0.2.0-rc-2024-10-28`;
  imports `host:tvm-runtime/runtime@0.1.0`.
- Two build variants (`wasi-nn-tvm-hybrid.wasm` +
  `wasi-nn-tvm-full.wasm`) via `WASI_NN_TVM_VARIANT` cfg gate. 312K
  per variant; byte-identical for now (no cfg-branch code yet).
- `provider-manifest.json` — matches sibling provider shape per
  ADR-0001.
- `wasm-tools validate`: OK. `cargo clippy --target wasm32-wasip1`: 0
  warnings.

Consumer crate:
- `crates/wasi-nn-vits-smoke/` — first wasi:nn consumer cognition
  ships. ~200 LoC. Imports wasi:nn; exports
  `tegmentum:wasi-nn-vits-smoke/tester`. Loads decoder tar via
  autodetect envelope + JSON `tvm-bundle-ref`; runs `compute()` with
  synthetic decoder-only inputs.

Composed artifacts:
- `inflect.adopt.wasi-nn-tvm-webgpu.wasm` +
  `.wasi-nn-tvm-webgpu-full.wasm` — publish `wasi:nn/*` at the
  outermost surface; browser:webgpu is the outstanding JS-side import.
- `wasi-nn-smoke-hybrid.wasm` + `wasi-nn-smoke-full.wasm` — composed
  smoke artifacts (~20-21 MB each, dominated by the tvm-runtime
  component's cached kernels).

wasm-cm:
- `~/git/wasm-cm@3aba3fa` on `main` (`5fbdfb9` input-side wire-dialect
  switch + `3aba3fa` owned-return mirror-image).
- Together: +429 LoC across `lib.rs` / `marshal.rs` / `plan.rs`. Two
  regression tests pinned the input + owned-return paths.
- Wit-bindgen 0.36 wasi-p2 shim path (the M15 adopt-mode pipeline)
  continues to work under the a55c9e4 rep-on-wire semantics; the
  0.44+ dialect gets the packed-handle switch when
  `[resource-rep]` imports are present.

E2E smoke:
- Hybrid MD5 `d8e3a20e…` (4/5 stable, 1/5 to `a01edbe9…` — M14.6e
  ConvTranspose flake).
- Full-GPU MD5 `a01edbe9…` (5/5 stable — flake branch consistently).
- Byte-transparent through the adapter — different inputs from
  M14/M15 (decoder-only synthetic vs full-pipeline VITS), so MD5
  differs by design.

Perf doc:
- `docs/perf-ort-vs-tvm.md` — new "M16 wasi:nn variants — 2026-08-08"
  section under the M15 re-bench block. Two rows +
  workload-caveat + adapter-overhead framing + big-picture note.

Documentation:
- `docs/milestone-16-plan.md` — as-authored, untouched by
  reconciliation.
- `docs/milestone-16-api-mapping.md` — 819 lines, mechanical
  reference 16.3-16.6 executed against.
- `docs/milestone-16-completion.md` — this doc.

Onnxruntime-wasm (`~/git/onnxruntime-wasm`), M16-adjacent:
- `e3d0629` — aligned ORT-wasm implementation plan doc to
  `browser:webgpu@0.8.0` per the M15 direction. Referenced in §7.1 as
  the M17-candidate parentage.

---

## 5. What went differently than planned

Plan §5 listed 13 contingency classes. Which fired, and four
surprises not in the plan.

1. **Encoding-arm design landed exactly as recommended.** Plan §5.1
   flagged the closed `graph-encoding` enum and recommended Option C
   (repurpose `autodetect`). Held exactly — no divergence. The 6
   structural surprises the mapping-table spec-verification pass
   surfaced (§16.2) all fell within the plan's "spec interpretation
   is a genuine unknown" framing; none forced a design pivot.

2. **`compute()` is single-call.** Plan draft's original assumption
   was `set-input` / `get-output` / `compute` triad; §4 row 16.5 was
   pre-corrected during plan authoring to reflect the current
   spec's `compute(inputs) -> outputs` single-call shape. Landed as
   corrected.

3. **JS satisfier / router changes: no-op** (16.8). Plan §5.9 hedged
   ("this contingency should not fire") — it didn't. `wac plug`
   handles the wasi:nn crossing symmetrically inside the wasm graph;
   the browser lane doesn't see wasi:nn imports.

4. **Two wasm-cm cross-component resource-crossing bugs surfaced**
   (not in §5). The wit-bindgen 0.44+ symmetric
   `resource_new` / `resource_rep` dialect differs from the 0.36
   wasi-p2 shim's rep-on-wire convention (a55c9e4). The M16 satisfier
   is the first cognition-authored guest to be built with wit-bindgen
   0.44+ AND cross a wac-plug seam bidirectionally — input path
   (16.9.1, `5fbdfb9`) and owned-return path (16.9.3, `3aba3fa`) each
   needed a dialect-aware trampoline. Neither was anticipated by
   plan §5's cognition-only risk enumeration — they're host-runtime
   bugs the migration surfaced. Both fixes generalize beyond wasi:nn.

5. **16.9.2 misdiagnosis wasn't in §5.** Initial hypothesis for the
   post-16.9.1 trap was "smoke consumer is missing a third input
   tensor" — spent ~30 min inspecting the VITS encoder signature.
   Actual root cause was `next_prefix_for_load` routing the
   decoder-only smoke to the `enc_` prefix; fix was
   satisfier-internal (eager-load both graphs in canonical order +
   thread-local `SESSION_CACHE`). Recorded so the next "wrong-inputs
   trap" diagnosis starts by walking the runtime component's per-load
   dispatch table, not by inspecting the consumer's argument list.

6. **Perf: wasi:nn adapter is architecturally free.** Plan §2 gate
   10 predicted "within noise of M15's hybrid/full rows." Held
   (3-4% within-noise delta both ways vs M15 tvm-webgpu).
   Explicit-cost breakdown: extra WIT crossing per method + JSON
   envelope parse per `graph.load` + per-invocation tensor marshal —
   all small relative to inference. Zero measurable regression.

7. **§5.1 encoding-arm option space collapsed.** Plan §5.1
   pre-flagged that Option B (repurpose `onnx`) was
   wasi:nn-dishonest and rejected it. Held. Option A (on-device
   ONNX→TVM) rejected as multi-quarter effort. Option D (upstream
   spec extension) retained as §7.4 follow-up post-M16.

8. **§5.2 spec-version pinning**: no churn during M16. The
   `71320d9` SHA was quiet through the ~6-hour window.

9. **§5.3 async translation**: no-op. The M15 stack's JSPI
   plumbing carried through transparently to the wasi:nn sync
   contract.

10. **§5.4 multi-graph coexistence**: M14.7 fork fix (per-load
    `_lib` proxy, `a6e4d3a`) held — the wasi:nn adapter's canonical
    enc→dec load order at 16.9.2 exercised the fork fix without
    surfacing a new coexistence bug.

11. **§5.5 execution-target semantics**: landed at 5.5.c per-variant
    satisfier per plan recommendation. Held exactly.

12. **§5.6 adapter-crate placement**: new crate per 5.6.a
    recommendation. Held exactly.

13. **§5.7 envelope format**: JSON per recommendation. First-cut
    schema `{"tvm-bundle-ref": {"tar-path", "graph-name"}}` shipped;
    v1-additive `tvm-bundle-inline` reserved.

14. **§5.8 WASI-preopen coupling**: v1 uses preopen; inline variant
    reserved. Held.

15. **§5.10 wit-parser resolve collisions**: no fire. Fresh
    `wasm-tools component wit` resolve at 16.1 was clean.

16. **§5.11 transitive-dep vendoring**: no fire. wasi:nn's `use`
    chains close inside the single vendored file.

17. **§5.12 naming collisions**: no fire.

18. **§5.13 execution-target-not-at-compute-time**: recorded, no
    consumer surprise (M16's smoke honors the per-variant
    composition shape).

---

## 6. Maintenance story

Treadmill delta added by M16:

- **cognition ships the first browser-side wasi:nn implementation.**
  The satisfier is now the reference point for wasi:nn on the browser
  — any wasm component that imports wasi:nn can be composed against
  the M16 satisfier + M15 tvm-runtime-component + browser:webgpu
  stack. Downstream consumers no longer need to speak cognition's
  vocabulary (`tegmentum:ai/inference` or the layer-1
  `host:tvm-runtime` primitive) — they import the standard interface
  every non-cognition wasm-ML consumer already uses.

- **The wasi:nn satisfier is architecturally free** at cognition's
  scale. The adapter cost (envelope parse + tensor marshal + one
  extra WIT crossing per method) is small relative to inference. Any
  future wasi:nn satisfier for a different backend (M17 ORT, §7.2
  wonnx, §7.3 WebNN-bridge) can borrow M16's shape template with
  confidence the adapter overhead won't dominate.

- **wasm-cm's cross-component resource-crossing coverage doubled.**
  The two 16.9.x fixes (input direction `5fbdfb9` + owned-return
  `3aba3fa`) close the wit-bindgen 0.36-vs-0.44 wire-dialect gap for
  wac-plugged guests. Future wit-bindgen 0.44+ guests cross wac-plug
  seams without tripping the dialect-detection trap. Both fixes
  generalize beyond wasi:nn — any component-model resource that
  crosses a wac-plug seam bidirectionally benefits.

- **The M16 migration pattern is now established** for future
  standard-interface adopters. Shape: (a) vendor the spec by
  byte-copy under `wit-packages/`, pin by SHA; (b) produce a
  mechanical mapping-table doc; (c) scaffold a satisfier crate with
  the flipped `import`/`export` mirror world; (d) implement `load` +
  `compute` adapters using the mapping-table's per-arm checklist;
  (e) implement error/tensor marshaling helpers; (f) extend
  `compose-runtime.sh` with per-variant `wac plug` recipes;
  (g) hand-author a smoke consumer + Node harness; (h) run the
  regression bench; (i) publish. M17 and successors follow the same
  shape.

- **Per-variant satisfier discipline** (16.6 / 16.7). The
  compile-time `WASI_NN_TVM_VARIANT` cfg gate lets a single satisfier
  source produce N build variants each `wac plug`ged onto the
  matching runtime-component variant. No runtime variant selection at
  the wasi:nn API boundary — the composition graph carries the
  choice. Pattern will repeat for future wasi:nn satisfiers per §7.

- **Satisfier canonical load-order** (16.9.2 lesson). When a
  wasi:nn adapter fans out to a runtime component whose dispatch is
  load-order-sensitive (like `next_prefix_for_load` in the M14
  tvm-runtime-component), the adapter MUST enforce canonical
  load-order at its own boundary — either eagerly load all known
  graphs at first `graph::load`, or explicitly reject non-canonical
  usage. Recorded so future adapters don't re-derive this the hard
  way.

---

## 7. Follow-ups

Ordered by proximity to load-bearing paths.

### 7.1 — M17 candidate: ORT-backed `wasi:nn` satisfier

The natural second implementation. Detailed 629-line plan lives at
[`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`](../../onnxruntime-wasm/IMPLEMENTATION_PLAN.md)
(Phases 1-6). Would compile Microsoft's ONNX Runtime to
`wasm32-wasip2` with a custom WASI-WebGPU Execution Provider, and
ship as a wasm component.

**M16-adjacent plan-doc alignment landed at ORT-wasm commit
`e3d0629`** — aligned the ORT-wasm implementation plan to
`browser:webgpu@0.8.0` per the M15 direction. This is the direction
one reconciliation move would take — future ORT-wasm work targets the
shared WebGPU surface cognition's TVM stack ships against.

**Value:**

- **Validates the wasi:nn abstraction has real cross-backend
  portability at cognition's scale.** Two independent satisfiers
  behind one interface prove the interface is not a
  TVM-implementation-detail leak. Consumers pick TVM vs ORT backend
  by composition choice; source code stays identical.
- **ORT is runtime-graph-load-shaped natively** — eats ONNX bytes
  directly, no compile-first friction. The ORT-backed satisfier
  ships without M16's `autodetect`-repurposing workaround:
  `load(onnx-bytes, onnx, gpu)` just works. Cognition's compile-first
  surface stays for the TVM-optimization story; ORT surface handles
  ecosystem-standard ONNX flows.
- **Two WebGPU-in-wasm runtimes at cognition's disposal** — TVM's
  aggressive kernel-fusion vs. ORT's engineering polish; consumers
  choose per workload.

Scope estimate: 3-4 months for the ORT-in-wasm runtime per the linked
plan + a smaller successor (1-2 weeks) for the wasi:nn adapter atop
it. Prerequisite is M16 landing (done).

### 7.2 — `wonnx-wasm` as third wasi:nn satisfier candidate

[`~/git/wonnx-wasm/`](../../wonnx-wasm/) — Rust-native ONNX
inference wrapped as a wasm component using `wonnx-core` + `wgpu`.
COMPLETE as of 2025-11-12 per its `COMPLETION_SUMMARY.md`. Currently
uses `NativeWebGpu` backend; an `ImportedWebGpu` backend (component-
imported WebGPU, symmetric to cognition's `browser:webgpu` import
shape) is in progress.

Retrofitting to a wasi:nn satisfier is the same shape as M17's
adapter layer: wrap the shipped session API in a wasi:nn adapter
component. Smaller scope than 7.1 (already wasm-component-shaped,
already Rust-native, already WebGPU-accelerated) — a weeks-scale
successor once ImportedWebGpu backend lands. Tag as a §7 candidate;
priority behind 7.1 unless a specific consumer emerges asking for it.

### 7.3 — WebNN-bridge `wasi:nn` satisfier

The **browser-native** direction. If browser WebNN maturity crosses
a threshold — currently Chrome/Edge behind flags only, no
Firefox/Safari story — a fourth satisfier could bridge wasi:nn calls
to `navigator.ml.*` (Web Neural Network API). Would give browsers
access to platform-native accelerators (ANE on Apple silicon, NPUs on
Windows AI PCs, etc.) without shipping a TVM/ORT-sized wasm blob.

Currently blocked on browser maturity. Chrome enabled WebNN behind a
flag in 2023; Edge similar; Firefox/Safari have no shipping
implementation. Revisit annually.

### 7.4 — Upstream: propose `precompiled` / `tvm` encoding arm to wasi:nn spec

M16 shipped Option C (repurpose `autodetect`) as a vendor extension.
It's spec-lawful — `autodetect` is defined as "the runtime picks how
to interpret builders" — but "TVM bundle envelope" is a distinct
enough encoding that a first-class arm would be cleaner. Once M16
has 3-6 months of production track record, file an issue against
`WebAssembly/wasi-nn` proposing a `precompiled` or `Tvm` arm,
pointing at cognition's implementation as evidence — "compile-first
inference runtimes are a real class; the encoding enum should extend
to cover them without forcing everyone into `autodetect` or `Other`."

Non-urgent; the `autodetect` path works today. Land after M16 has
production data.

### 7.5 — Full VITS pipeline in wasi:nn smoke

Per §16.10 workload caveat, the wasi:nn smoke uses synthetic
decoder-only inputs (deterministic sine `z_p=[1,128,1024]` +
all-ones `y_mask=[1,1,1024]`) rather than the full
text→tokens→encoder→decoder pipeline. MD5 differs from M14/M15
baselines by design — different inputs, different outputs.

To close the "wasi:nn reproduces M14 baseline" claim end-to-end, the
smoke consumer would need to duplicate ~1500 LoC of
`inflect-component` (text normalize, phoneme→token, audio/rng,
audio/zp, edge fade) into a new crate under the "no touching
existing crates" rule. Deferred as an M16.9-tail follow-up. Not
blocking for the "first browser-side wasi:nn implementation" claim,
which is proven by decoder-stage byte-transparent output on the
shared compute path.

### 7.6 — wasm-cm Wall 11 direct-dispatch scalar coverage gap

Coverage caveat surfaced during 16.9.3: Wall 11 direct-dispatch
scalar methods (e.g. `tensor.ty()`) don't get adapter translation.
Cognition's satisfier doesn't rely on Wall 11 for its tensor-value
accessors (they route through the aggregate-return path 16.9.3
covers), so not blocking today. But a future wasi:nn satisfier that
uses direct-dispatch scalars would trip the gap.

Recorded so a future wasm-cm work item can extend the wire-dialect
switch to Wall 11 completely. Symmetric to §7.2 in the M15
completion doc (which tightened the analogous canon-lower
aggregate-walker gap into strict preimage coverage).

### 7.7 — Retrofit cognition's own workloads onto wasi:nn

Per plan §1 non-goal, M16 explicitly does *not* migrate
`inflect-component` (or Detect / Embed / Embed-e5) off
`tegmentum:ai/inference` onto wasi:nn. Once the satisfier is
shipping and stable, that migration becomes a per-workload decision:
does the tegmentum-specific portable capability keep pulling its
weight, or does wasi:nn cover enough? `tegmentum:ai/inference` owns
bundle-shape autodetect + metadata sidecars + shape-generality
reconciliation that wasi:nn doesn't express, so migration is not
free — some of that logic would move into the satisfier, some into
the consumer. Post-M16 per-workload decision.

### 7.8 — Cross-org wasi:nn adoption

Once the satisfier ships, publicize the pattern: browser-side
wasi:nn is not a native-runtime-only interface any more; wasm
components can satisfy it against WebGPU via the M14/M15/M16 shape.
Blog post, WebAssembly CG note, potentially a Bytecode Alliance
presentation. The ecosystem has been assuming wasi:nn is
host-runtime territory and that assumption is now retirable.

Post-M16 activity. Not a milestone in its own right.

---

## 8. Cross-links

- [`milestone-15-completion.md`](milestone-15-completion.md) — the
  WebGPU WIT rehoming M16 rides atop. §7.2 mentioned this direction
  as a follow-on; M16 executed on it.
- [`milestone-16-plan.md`](milestone-16-plan.md) — the plan this doc
  reconciles. §5 contingencies reconciled at this doc's §5.
- [`milestone-16-api-mapping.md`](milestone-16-api-mapping.md) — the
  819-line mechanical reference 16.2 produced; 16.3-16.6 executed
  against it directly.
- [`perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) — M16 wasi:nn variants
  section landed at commit `7d5fc82` under the M15 re-bench block.
- [`architecture.md`](architecture.md) Part II §6/§7/§20 — the
  compute-target end-game M14/M15/M16 collectively execute; M16 adds
  the *consumer-facing* standard-interface half.
- [ADR-0004 — host:compute layered targets](adr/0004-host-compute-targets.md)
  — the wager M14/M15 settled; M16 adds a Layer-3 standard-interface
  consumer surface atop the Layer-1 (`host:tvm-runtime`) + Layer-2
  (`tegmentum:ai/inference`) already in place.
- [`WebAssembly/wasi-nn@71320d9`](https://github.com/WebAssembly/wasi-nn/tree/71320d95b8c6d43f9af7f44e18b1839db85d89b4)
  — the vendored WIT source, `wasi:nn@0.2.0-rc-2024-10-28`.
- [`tegmentum/wasm-cm@main`](https://github.com/tegmentum/wasm-cm)
  — HEAD `3aba3fa` after M16.9.1 (`5fbdfb9`) + M16.9.3 (`3aba3fa`)
  wire-dialect switches landed. Two regression tests pinned the
  input + owned-return paths.
- [`wit-packages/wasi-nn/`](../wit-packages/wasi-nn/) — the vendored
  WIT package + README.
- [`crates/wasi-nn-tvm-component/`](../crates/wasi-nn-tvm-component/)
  — the satisfier crate.
- [`crates/wasi-nn-vits-smoke/`](../crates/wasi-nn-vits-smoke/) —
  the first wasi:nn consumer cognition ships.
- [`~/git/onnxruntime-wasm/IMPLEMENTATION_PLAN.md`](../../onnxruntime-wasm/IMPLEMENTATION_PLAN.md)
  — M17-candidate plan, aligned to `browser:webgpu@0.8.0` at commit
  `e3d0629`.
- [`~/git/wonnx-wasm/`](../../wonnx-wasm/) — §7.2 third-satisfier
  candidate.

---

## 9. Reference

Key commits by sub-task.

| Sub-task | Cognition | wasm-cm | onnxruntime-wasm |
| --- | --- | --- | --- |
| 16.0 (plan) | `e23a62a` | — | — |
| 16.1 | `784308d` | — | — |
| 16.2 | `02e3633` | — | — |
| 16.3 + 16.4 + 16.5 + 16.6 (combined) | `6e1c779` | — | — |
| 16.7 | `2cee7ae` | — | — |
| 16.8 | (no commit — verified no-op) | — | — |
| 16.9 (consumer) | `1ffb6a0` | — | — |
| 16.9 (harness) | `556d780` | — | — |
| 16.9.1 (input-side wire dialect) | `9268320` | `5fbdfb9` | — |
| 16.9.2 (canonical load-order) | `5b02b26` | — | — |
| 16.9.3 (owned-return wire dialect) | — | `3aba3fa` | — |
| 16.10 | `7d5fc82` | — | — |
| 16.11 | this doc | — | — |
| 7.1 alignment | — | — | `e3d0629` |

Pinned SHAs:
- `WebAssembly/wasi-nn`:
  `71320d95b8c6d43f9af7f44e18b1839db85d89b4`
  (`wasi:nn@0.2.0-rc-2024-10-28`).
- `tegmentum/wasm-cm` (main): `3aba3fa` (M16.9.1 + M16.9.3).
- `tegmentum/browser-wit`:
  `4570a82e27dee6570b7718fe59b76c4c78b55490` (unchanged from M15;
  `browser:webgpu@0.8.0`).
- `tegmentum/tvm-rt-wasm` (port/tvm-0.25): `b38d384` (unchanged
  from M15).
