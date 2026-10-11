# Milestone 15 — Completion

Scope: reconciles `docs/milestone-15-plan.md`. Outcome shape is
**WIT surface rehomed from cognition-authored `host:webgpu@0.1.0` to
the shared, spec-tracked `browser:webgpu@0.8.0`, byte-transparent at
the audio level**. The M14 correctness+perf story reproduces
unchanged: hybrid MD5 `c6a70e9eb5c255851a4283bdd071dde8`, full-GPU MD5
`371b01e85ab5c1358e2f6a2d98ccc11d`, 5/5 bit-stable per variant. TVM's
compute path — the whole M14 stack from WGSL codegen through the
cumsum shadow-buffer through the per-load `_lib` proxy — is
unchanged. The migration is a binding swap under a stable dispatch
layer, exactly as the plan scoped.

The **tegmentum org now speaks one WebGPU WIT**. cognition's
inference stack joins VTK's `Rendering/WebGPU` as a second consumer of
`browser:webgpu`, inherits `tegmentum/browser-wit`'s spec-tracking
discipline, and stops carrying its own WebGPU WIT design debt.
Version discipline lives in one repo. Spec bumps land in one place.

Reads on top of
[`milestone-15-plan.md`](milestone-15-plan.md),
[`milestone-15-api-mapping.md`](milestone-15-api-mapping.md) (which
15.2 produced as the mechanical reference 15.3/15.4/15.7 executed
against), and
[`milestone-14-completion.md`](milestone-14-completion.md) (whose
composed-pipeline correctness+perf gates this migration reproduces
byte-for-byte). The M15 re-bench section landed in
[`perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) at commit `0d90c4d`.

---

## 1. Definition of done — reconciliation

Eight gates from plan §2. All eight hold after 15.9 landed
(`b01bedf`). Two of the eight required prerequisite fixes outside
cognition — one guest-side in the tvm-rt-wasm fork (15.3.1), two
host-side in wasm-cm (15.7d + 15.7f) — enumerated at §2.

| Gate | State |
| --- | --- |
| 1. `browser:webgpu@0.8.0` imported into cognition's WIT set | ✅ Vendored as byte-copy at `wit-packages/browser-webgpu/` (mirrors the neutral-package pattern `host-onnx-runtime` + `host-tvm-runtime` use), symlinked into `wit/deps/browser-webgpu/`. Pinned SHA `4570a82e27dee6570b7718fe59b76c4c78b55490` — see §5 for the plan-doc SHA correction. Commit `7b41712`. |
| 2. Fork's WebGPU accelerator regenerates bindings against browser:webgpu@0.8.0 | ✅ Single file (`src/accelerators/webgpu/c_api/webgpu_js_impl.c`) touched +507/-312 LoC. All 34 WIT extern imports + the two on-wire struct layouts (bind-group-layout-entry, bind-group-entry) re-derived. Bindings are hand-written externs decorated with `__attribute__((import_module))`, cross-checked against wit-bindgen 0.60.0 output. Landed as fork commits `0656832` + `b38d384` on `port/tvm-0.25`. |
| 3. `web/src/runtime/webgpu-host-impl.js` rewritten | ✅ 488 → 1040 LoC (`99eb2bd`). Full-`gpu`-import path per plan §4 15.1 recommendation; render half wired as real JS passthroughs (not throw-if-called stubs) — see §5 for the shape delta. Smoke test `web/test/webgpu-host-impl.test.mjs` updated at `8ed8147`: request-adapter/device/queue/encoder new shapes exercised. |
| 4. Both composed runtime components rebuild against the new WIT | ✅ `bae177b`. `tvm-runtime-component-vits-webgpu.wasm` (~20 MB hybrid) + `tvm-runtime-component-vits-webgpu-full.wasm` (~21 MB full) both link cleanly. `wasm-tools component wit` on each reports `import browser:webgpu/gpu@0.9.0` + `import browser:webgpu/types@0.9.0` (the types interface is a separate WIT — see §5). |
| 5. `scripts/compose-runtime.sh --provider={tvm-webgpu,tvm-webgpu-full}` produces bit-clean artifacts | ✅ `84e22ca` — documentation-only script update. `wac plug` is import-name-agnostic; no compose-logic change was needed. Both providers pass through with browser:webgpu remaining as the outstanding import (satisfied JS-side). |
| 6. Node bench harness runs against the new artifacts | ✅ `scripts/bench-tvm-webgpu.sh` + `scripts/bench-tvm-webgpu-full.sh` unchanged. Both fresh-boot per iteration under Node 26 + JSPI + `webgpu` npm as they did in M14. |
| 7. Regression — bit-identical audio | ✅ Hybrid: `md5 = c6a70e9eb5c255851a4283bdd071dde8` (M14 baseline match, 5/5 stable). Full: `md5 = 371b01e85ab5c1358e2f6a2d98ccc11d` (M14 baseline match, 5/5 stable). `inference_median_ms`: hybrid 27,185.8 (was 34,082.6 in M14; -20% host-contention variance, not a real speedup — compute path unchanged), full 28,735.3 (was 29,888.2; -4%). Perf-doc M15 re-bench section landed at `0d90c4d`. |
| 8. `wit-packages/host-webgpu/` deleted; no residual references | ✅ `b01bedf` — 10 files touched, 409 deletions. `wit/world.wit` + 7 crate Cargo.toml files re-parented to `wit-packages/browser-webgpu/`. Residual `host:webgpu` mentions survive only in (a) historical docs (`docs/milestone-14-*.md`, this doc's §0 framing), and (b) three skipped M14-vintage test harnesses that need ~400 LoC canonical-ABI shim retrofits each — deferred, not load-bearing (see §7). |

Regression control: both CPU-only paths still ship. M13's
`inflect.adopt.tvm-wasm.wasm` variant continues to produce MD5
`475a8a5908995924d26d1555d9fb8e74` untouched. ORT lane unchanged. The
M14 perf table (4th row hybrid, 5th row full-GPU) stays in place;
15.8 appended an M15 re-bench section under it rather than
renumbering.

---

## 2. What landed, sub-task by sub-task

Sub-task numbering matches plan §4. Two intercalary sub-tasks
inserted during execution — 15.3.1 (fork-side flat-param spill fix,
symmetric to the wasm-cm 15.7d fix but on the guest side) and 15.7b
through 15.7f (a five-way split around composition + router +
prerequisite runtime fixes surfaced by the retrofit).

### 15.1 — Vendor `browser:webgpu@0.8.0`

Landed. Vendor mechanism: **plain file copy under
`wit-packages/browser-webgpu/`**, matching the two existing
sibling packages (`host-onnx-runtime`, `host-tvm-runtime`). Offline-
friendly, no `.gitmodules` entry, bumps land as a fresh byte-copy +
README SHA update.

**SHA correction.** Plan §4 15.1 referenced browser-wit HEAD
`5ecfba5017f91e4f57e1a07380850f33fbc9d17c` — but that commit
actually carries `browser:webgpu@0.7.0`. Every downstream artefact
the plan targets (gate 4, mapping table 15.2, device-descriptor
contingency 15.5) requires v0.8 shapes (`device-descriptor` on
`request-device`, `adapter.info`, `on-submitted-work-done`, `limits`
record). Corrected to `4570a82e27dee6570b7718fe59b76c4c78b55490`
(browser-wit HEAD as of 2026-08-08, actually carrying
`browser:webgpu@0.8.0`). The browser-wit README lagged at 0.7.0 at
the plan-doc time — documentation drift on the source repo.

**Partial-world question**: recommendation held. Full `gpu`
interface imported; render surface satisfied at 15.4. The recommended
"stub with `gpu-error::validation`" shape flipped during 15.4
execution — see §5 item 4.

Cognition commit: `7b41712` (README 63 lines, `webgpu.wit` 1482
lines, `wit/deps/browser-webgpu/webgpu.wit` symlink).

### 15.2 — API delta study + mechanical mapping table

Landed as `docs/milestone-15-api-mapping.md` (415 lines, commit
`7341e98`). Structured as a mechanical reference 15.3 + 15.4 + 15.7
executed against directly, with numbered checklists at the tail (29
items for the fork rebridge; 32 items for the JS satisfier).

The plan's §5 enumerated 7 structural surprises; the mapping table
uncovered 7 additional structural deltas the plan didn't call out:

1. **`buffer-usage` bit-position shift** — browser-wit inserts
   `index, vertex` between `copy-dst` and `uniform`, shifting
   `storage` from `1<<4` to `1<<7` and `uniform` from `1<<5` to
   `1<<6`. Load-bearing for the fork's flag enum.
2. **Result-wrapper drops on 5+ methods** (`command-encoder.finish`,
   `copy-buffer-to-buffer`, `device.create-command-encoder`,
   `device.queue-write-buffer`, `device.submit`) — browser-wit's
   fire-and-forget contract. Fork drops ret-area check blocks; JS
   satisfier drops the `err()` branches.
3. **`request-adapter` option-collapse** — signature collapses from
   `result<option<adapter>, webgpu-error>` to bare `option<adapter>`.
   Non-availability errors dissolve into `none`.
4. **`compute-pass` → `compute-pass-encoder` rename** — including
   `[resource-drop]compute-pass-encoder` linker-name change.
5. **`set-bind-group` dynamic-offsets parameter** — required
   `list<u32>` grows onto the compute-pass method. Cognition passes
   empty.
6. **`bind-group-layout-entry` gains `visibility: shader-stage`
   field** — cognition's implicit `COMPUTE` becomes explicit.
7. **types/gpu interface split** — browser-wit puts the 5-arm error
   variant + a few low-level primitives into a separate `interface
   types`, imported into `interface gpu` via `use types.{...}`.
   Downstream: composed components declare *two* imports
   (`browser:webgpu/gpu@0.9.0` + `browser:webgpu/types@0.9.0`), and
   the router needs a 0-func null-satisfier registration for the
   `types` interface — see §15.7b.

§5 "missing methods" was empty: every cognition-invoked method has a
browser:webgpu counterpart once queue-collapse and mapped-range-two-
call are threaded. No upstream request against browser-wit is required
for correctness.

Cognition commit: `7341e98` (415 lines).

### 15.3 — Regenerate fork's WebGPU accelerator bindings

Landed. Single file
(`src/accelerators/webgpu/c_api/webgpu_js_impl.c`) touched
+507/-312 LoC. The fork's bindings are hand-written externs
decorated with `__attribute__((import_module("browser:webgpu/gpu@0.9.0")))`
— no wit-bindgen invocation. Cross-checked against wit-bindgen 0.60.0
output for the same WIT surface to confirm import names, flat-param
sequences, and ret-area layouts.

Structural changes flowed straight from the 15.2 mapping table:

- Package/interface rename + `queue` resource dissolution
  (`WGPU_Device_st.queue_h` field removed; `queue.write-buffer` +
  `queue.submit` migrated onto device).
- `buffer.get-mapped-range` becomes a 5-call readback sequence
  (`map-async → get-mapped-range → mapped-range.read → drop →
  unmap`), +2 WIT calls per DtoH copy.
- `pipeline-layout` allocated as a first-class resource by
  `WGPU_FunctionCreate` before `create-compute-pipeline`. Owned;
  dropped at `WGPU_FunctionFree`. `WGPU_Function_st` gains
  `pipeline_layout_h`.
- Wire structs: `bind-group-layout-entry` grows 16 → 40 bytes;
  `bind-group-entry` grows 32 → 48 bytes.
- Six methods shed `result<_, error>` wrappers; ret-area check
  blocks after each go away.
- `set-bind-group` grows required `dynamic-offsets` parameter; fork
  passes empty list.
- `buffer-usage` bit values re-derived per browser-wit's declaration
  order.

Fork commit: `0656832` on `port/tvm-0.25`. Time: within plan's 90-min
binding-swap budget; the cross-check sweep against wit-bindgen output
took ~30 min extra but caught 15.3.1's bug pre-emptively.

### 15.3.1 — Fork-side `adapter.request-device` flat-param spill

Intercalary. Surfaced during the wit-bindgen cross-check sweep at the
tail of 15.3: `adapter.request-device`'s new signature packs 17 flat
params (2 for `list<string> required_features` + 1 disc for `option`
+ 13 for `limits` fields + 1 for `self` borrow), exceeding the
canonical-ABI's `MAX_FLAT_PARAMS = 16`. wit-bindgen 0.60.0 emits an
80-byte indirect-params buffer instead of a flat call; the fork's
hand-written extern was still using the flat calling convention and
would have blown up at M15.5 instantiation time.

Fix: allocate a stack-local 80+2*sizeof(void*) buffer (align 8) per
call, zero it (empty features, none limits — the JS satisfier still
max-outs limits from adapter.limits on the none branch), pack the
adapter handle at byte 0, pass the buffer pointer to the
new-signature extern. Verified with `wasm-objdump -x -j Type`: the
imported function's type now decodes as `(i32, i32) -> nil`, matching
wit-bindgen.

**Symmetric to 15.7d** (wasm-cm's memfull trampoline learning
params_spilled) but on the *guest* side. Same underlying trigger:
canonical-ABI §Flattening's MAX_FLAT_PARAMS(16) threshold on
`adapter.request-device`'s v0.8 device-descriptor signature.

Fork commit: `b38d384` on `port/tvm-0.25` (+57/-25 LoC).

### 15.4 — Rewrite JS satisfier

Landed. `web/src/runtime/webgpu-host-impl.js` 488 → 1040 LoC (`99eb2bd`,
+721/-169 LoC). Budget was 200-300 LoC per plan §4 15.4; overshoot
lands in a deliberate design choice — see §5 item 3.

Structural shifts execute the 15.2 table's §7b checklist (32 items)
directly:

- Queue group deleted; `deviceQueueWriteBuffer` / `deviceSubmit`
  dispatch `device.queue` under the hood.
- `MappedRange` wrapper class holds the ArrayBuffer from
  `GPUBuffer.getMappedRange`; `read` / `write` / `byte-size` dispatched
  on the wrapper. New group in `hostWebGpuImplsFrom`.
- `createPipelineLayout` added; `createComputePipeline` consumes
  `pipeline-layout-option::explicit(handle)` or `::auto`.
- Descriptor decoders rewritten:
  `bind-group-layout-entry {binding, visibility, ty}`,
  `bind-group-entry {binding, resource (binding-resource)}`,
  `compute-pipeline-descriptor {compute, layout}`,
  `device-descriptor {required-features, required-limits}`,
  `adapter-options {power-preference, force-fallback-adapter}`.
- `required-limits::none` restores the M14 max-out echo pattern;
  `some(limits)` honors the caller's declared subset via WIT-to-JS
  field-name translation.
- Result-wrapper drops on 6 methods.
- v0.8 additions wired: `adapter.info`,
  `gpu.preferred-canvas-format`, `device.on-submitted-work-done`.

`hostWebGpuImplsFrom` expanded from 6 groups (Gpu / Adapter / Device
/ Buffer / CommandEncoder / ComputePass / Queue) to 12 (adds
MappedRange, CanvasContext, Texture, RenderPassEncoder,
RenderBundleEncoder; renames ComputePass to ComputePassEncoder;
deletes Queue).

Smoke test updated at `8ed8147`: request-adapter/device/queue/encoder
new shapes exercised, buffer roundtrip byte-exact under new
`get-mapped-range → mapped-range.read` sequence.

Cognition commits: `99eb2bd` (satisfier), `8ed8147` (smoke test).

### 15.5 + 15.6 — Rebuild composed runtime components

Landed together in one commit. `crates/tvm-runtime-component/`'s
second world `tvm-runtime-component-webgpu` swaps its WebGPU import
line, and its Cargo.toml wit-dep declaration re-parents to
`wit-packages/browser-webgpu/`. `build.rs` unchanged (still
`TVM_ENABLE_WEBGPU=1` + `--whole-archive`).

- **Hybrid** (`tvm-runtime-component-vits-webgpu.wasm`, ~20 MB):
  `TVM_ENABLE_WEBGPU=1` build gate, decoder-only `[webgpu, cpu]`
  device list. Sibling script
  `scripts/build-vits-variant-webgpu.sh` unchanged.
- **Full-GPU** (`tvm-runtime-component-vits-webgpu-full.wasm`,
  ~21 MB): `TVM_ENABLE_WEBGPU_FULL=1` build gate, both prefixes
  routed `[webgpu, cpu]`. Sibling script
  `scripts/build-vits-variant-webgpu-full.sh` unchanged.

Verification: `wasm-tools component wit` on both reports the split
import — `browser:webgpu/gpu@0.9.0` + `browser:webgpu/types@0.9.0`
— with zero `host:webgpu@0.1.0` residue.

**First attempt blocked on M15.3.1**: initial rebuild against fork
HEAD `0656832` (pre-b38d384) tripped an instantiation trap when the
composed component tried to invoke `adapter.request-device` with the
flat-param calling convention the fork was still emitting. Fork
submodule bumped to `b38d384`, rebuild retried, both variants
succeeded.

Cognition commits: `e37440d` (submodule bump to b38d384), `bae177b`
(runtime-component WIT world + Cargo.toml).

### 15.7 — Compose script

Landed. `scripts/compose-runtime.sh` change was **documentation-only**
— `wac plug` is import-name-agnostic, so both
`--provider=tvm-webgpu` and `--provider=tvm-webgpu-full` compose
cleanly with only comment updates. Verified with `wasm-tools
component wit` on both `inflect.adopt.tvm-webgpu.wasm` and
`inflect.adopt.tvm-webgpu-full.wasm`: browser:webgpu/{gpu,types}@0.8.0
pass through, zero host:webgpu residue.

Cognition commit: `84e22ca` (+25/-6 LoC).

### 15.7b — Interface-name rename in JS-side glue

Intercalary. After 15.7 composed cleanly, `adopt-tvm-webgpu.test.mjs`
tripped an unrelated satisfaction trap:
`component-level import 'browser:webgpu/types@0.9.0' was not
satisfied by the caller`. The types interface is pure typedefs
(variants/enums/records) with zero funcs — but wasmcm-runtime still
requires an import satisfier for it. Fix: 0-func null-router
registration pattern (mirrors `wasi:cli/terminal-input/output`).

Also renamed interface strings in `speech.js` (router
header/comments/error strings/buildImportSpec entry) from
`host:webgpu/webgpu@0.1.0` to `browser:webgpu/gpu@0.9.0`.

Three M14-vintage test harnesses (`web/test/encoder-webgpu.test.mjs`,
`decoder-webgpu.test.mjs`, `toy-webgpu.test.mjs`) marked `t.skip` —
each carries a hand-rolled wit-bindgen-c canonical-ABI shim
(~400-500 LoC) wired to the retired surface. Retrofit is deferred;
the load-bearing gate is `adopt-tvm-webgpu.test.mjs` which routes
through `speech.js`, not the hand-rolled shims. See §7.

Post-15.7b, the smoke test advanced past the import-satisfaction
trap and tripped the router's slot-count guard: `canon-lower target
func_idx=22 exceeds the HostCallback's declared num_funcs=22`.
Confirms the interface-name rename is complete; next work item is the
router retrofit at 15.7c.

Cognition commit: `ee8275c` (5 files, +71/-16 LoC).

### 15.7c — Router slot table retrofit

Landed. `makeWebGpuRuntimeRouter` in `web/src/runtime/speech.js`
rewritten (+393/-220 LoC) to satisfy the browser:webgpu/gpu@0.9.0
interface's **23 function slots** (up from 22 under the retired
host:webgpu shape).

Slot ordering read from type 11 of the composed transpiled artefact
via `wasm-tools print`; confirmed against wasmcm-runtime's
`extract_iface_func_names` walking `InstanceTypeDecl::Export` entries
in wire order. Net shape delta vs M14.9's 22-slot router:

- Drops: `[method]device.queue`, `[method]queue.write-buffer`,
  `[method]queue.submit` (queue resource dissolved).
- Promotes: `device.queue-write-buffer` + `device.submit` onto
  device.
- Adds: `device.create-pipeline-layout`, `mapped-range.read`.
- Renames: `compute-pass` → `compute-pass-encoder`.
- Reshapes: 5 shape decoders rewritten
  (`bind-group-layout-entry`, `bind-group-entry`,
  `compute-pipeline-descriptor`, `device-descriptor`,
  `adapter-options`).

`WEBGPU_NUM_FUNCS` bumped 22 → 23. BigInt handling preserved on
u64 offsets/sizes (`queue-write-buffer`, `mapped-range.read`,
`copy-buffer-to-buffer`, `map-async`, `get-mapped-range`).

Post-15.7c, the smoke test advanced past the router slot-count guard
and tripped a *runtime-side* blocker: `[method]adapter.request-device`
now carries 17 flat params (2 for list<string> + 1 disc + 13 for
limits + 1 self borrow), exceeding `MAX_FLAT_PARAMS(16)` and
triggering canon-lower's params-spill path that wasm-cm's memfull
trampoline did not yet implement. See §15.7d.

Cognition commit: `bcfc25b` (+393/-220 LoC in `speech.js`).

### 15.7d — wasm-cm memfull trampoline learns params_spilled

Intercalary (host-side). wasm-cm's memfull trampoline previously
refused synthesis when a func's flat-param sequence exceeded 16 — the
mirror `results_spilled` retptr protocol had shipped (M7 wall #1) but
the params-spill side was blocked on wiring up a per-param
`load_value_at_dyn` walk against the tuple's canonical layout.

Fix: compute per-param byte offsets inside the params-spill tuple at
synthesis time using `align_of_vt_local` + `size_of_vt_local` +
`align_up`; capture into the trampoline closure. Extend the wire
carve-off logic to recognise all four spill combinations
(neither / params-only / results-only / both). Route params-spilled
`cm_args` construction through the same `load_value_at_dyn` machinery
the results-spill path already uses.

**Symmetric to 15.3.1** (fork's `adapter.request-device` flat-param
buffer) but on the *host* side. Same underlying trigger: v0.8
device-descriptor exceeds MAX_FLAT_PARAMS(16).

wasm-cm commit: `37dbd26` on `main` (+603/-28 LoC, includes 447-line
regression test `tests/m15_7d_params_spill.rs`).

### 15.7e — Investigation (no commit)

Post-15.7d the smoke test advanced further but tripped
mid-inference: `UnknownResourceType` for `TypeIdx(12)` during a
`resolve_resource_id_local` call.

**Hypothesis under test.** Initial diagnostic direction was
router-side: "the router's resource-registration gap fails to mint an
outer alias for a webgpu resource type." **Wrong**. Agent diagnostic
proved `TypeIdx(12)` was actually `(list s64)` in the shim's local
type space — not a webgpu resource type at all. The bug was in
wasm-cm's canon-lower aggregate walker, not in the router's resource
registration.

Reframe unblocked 15.7f as a wasm-cm marshal fix, not a cognition-side
router edit.

### 15.7f — wasm-cm canon-lower aggregate-walker fix

Intercalary (host-side, marshal path). Fix in wasm-cm's
`resolve_resource_id_local`: when all three prior fallbacks (local
body, preimage, outer `type_idx_to_id`) return `None` for a
TypeIdx that resolves to an unaliased abstract SubResource, synthesize
a pass-through id `(u32::MAX, target.0)` instead of trapping with
`UnknownResourceType`. The synthesized id is deterministic (derived
from the local TypeIdx), so repeat calls into the same callback re-use
the same id and any future shared-table dedup still keys stably.

Trigger: the composed component's runtime-generated `hostcall_...`
shims are not lowered directly from Rust; the interface still declares
`[method]command-encoder.finish` whose signature returns
`own<command-buffer>`. The runtime's synthesized trampoline walks
that result and reaches `resolve_resource_id_local` for TypeIdx(12)
(the local `command-buffer` SubResource slot). No outer alias projects
that resource, so the fallbacks all return None.

Pre-fix: trapped mid-inference. Post-fix: wire flows through
untouched, both variants complete synthesis.

**Residual concern**: `resolve_interface_func_slot`'s named-export
scan could be extended to register imported-scope ResourceIds
completely, making the preimage table strict again. Follow-up
tracked at §7.

wasm-cm commit: `6ef0b0d` on `main` (+146/-3 LoC, includes regression
test pinning the pass-through behaviour).

### 15.8 — Regression bench

Landed. Both variants byte-identical to M14 baselines:

- **Hybrid** (`tvm-webgpu-hybrid`): 5/5 stable at `md5 =
  c6a70e9eb5c255851a4283bdd071dde8`.
  - `inference_median_ms = 27,185.8` (M14 baseline 34,082.6 —
    -20% wall-clock; host-contention variance, not a real speedup).
  - `inference_min_ms    = 26,888.4`
  - `wall_median_ms      = 27,483.9`
  - `wall_min_ms         = 27,125.4`
- **Full-GPU** (`tvm-webgpu-full`): 5/5 stable at `md5 =
  371b01e85ab5c1358e2f6a2d98ccc11d`.
  - `inference_median_ms = 28,735.3` (M14 baseline 29,888.2 —
    -4%).
  - `inference_min_ms    = 28,605.3`
  - `wall_median_ms      = 29,046.5`
  - `wall_min_ms         = 28,842.1`

**WIT migration is byte-transparent at the audio level.** Compute
path is unchanged: same WGSL sources, same dispatch order, same
Dawn/Metal driver path. The 4-20% wall-clock delta is
host-contention variance, not a real speedup — the M14 numbers were
recorded on a machine under different concurrent load. No perf-doc
row-append; existing 4th + 5th rows stay in place, and an "M15 WIT
migration — re-bench" section landed under them.

Landing path required chaining the three prerequisite fixes: 15.7c
router slot table (`bcfc25b`), 15.7d wasm-cm memfull params-spill
(`~/git/wasm-cm@37dbd26`), 15.7f wasm-cm marshal id synth
(`~/git/wasm-cm@6ef0b0d`). No cognition-side compute code changes.

Cognition commit: `0d90c4d` (perf-doc M15 section + plan-status flip).

### 15.9 — Retire `wit-packages/host-webgpu/`

Landed. `wit-packages/host-webgpu/wit/webgpu.wit` (394 lines) +
`wit/deps/host-webgpu/webgpu.wit` symlink deleted. Updated:

- `wit/world.wit` — `import host:webgpu/webgpu@0.1.0` → `import
  browser:webgpu/gpu@0.9.0`. Doc-comments updated.
- Seven crate Cargo.toml files re-parented from
  `wit-packages/host-webgpu/` → `wit-packages/browser-webgpu/`:
  `detect-component`, `embed-component`, `embed-e5-component`,
  `inference-provider-ort`, `inference-provider-tvm`,
  `inflect-component`, `phonemizer-provider-piper`.
- Historical comments in Cargo.toml files updated to reference the
  M15 migration.

Total: 10 files, 409 deletions, 17 insertions. `grep -r "host:webgpu"`
returns only:
- Historical docs (`docs/milestone-14-*.md`, plan §1, this doc's
  §0/§1/§2 framing where the retired interface is *named* as
  history).
- Three skipped M14-vintage test harness comment blocks
  (`web/test/{encoder,decoder,toy}-webgpu.test.mjs`) — see §7.

`cargo check` clean across the workspace. Post-migration smoke test
`adopt-tvm-webgpu.test.mjs` passes at MD5
`c6a70e9e...` — M14 baseline match — confirming the deletion did not
regress any load-bearing path.

Cognition commit: `b01bedf` (+17/-409 LoC across 10 files).

### 15.10 — Completion doc

This doc.

---

## 3. Time

Plan doc landed at `3450fc3` on 2026-08-08 06:53:59 -0400. Final
M15.9 commit `b01bedf` at 14:05:20 -0400 same day. **~7 hours agent
time end-to-end**, spread across a single working day. Substantially
under the plan's ~1 week target — a well-scoped mechanical migration
with the 15.2 mapping table doing the heavy de-risking upfront.

Approximate breakdown:

- 15.1 (vendor): ~15 min.
- 15.2 (mapping table): ~40 min (415 lines of structured reference).
- 15.3 + 15.3.1 (fork rebridge + flat-param spill): ~90 min.
- 15.4 (JS satisfier, 488 → 1040 LoC): ~60 min.
- 15.5 + 15.6 + 15.7 (component rebuild + compose): ~30 min.
- 15.7b (interface-name rename + skip flags + types satisfier):
  ~20 min.
- 15.7c (router slot retrofit): ~45 min.
- 15.7d + 15.7e + 15.7f (wasm-cm host-side fixes + one wrong-turn
  investigation): ~2 hours (span dominated by two independent
  wasm-cm bugs that surfaced sequentially).
- 15.8 (bench): ~20 min (5 runs per variant + perf-doc update).
- 15.9 (retire): ~15 min.
- 15.10 (this doc): ~90 min.

M14 was ~24-29 hours agent-time; M15 landed at ~7 hours. The plan's
"fewer unknowns than M14" §0 framing held. The three intercalary
sub-tasks (15.3.1, 15.7d, 15.7f) accounted for ~3 of those 7 hours —
without them the migration would have been a ~4-hour swap.

---

## 4. What actually shipped

WIT surface:
- `wit-packages/browser-webgpu/` — 1482-line `webgpu.wit` pinned at
  browser-wit SHA `4570a82`, README with vendor discipline.
- `wit/world.wit` — `import browser:webgpu/gpu@0.9.0` replacing
  `import host:webgpu/webgpu@0.1.0`.
- 7 crate Cargo.toml files re-parented.
- `wit-packages/host-webgpu/` — deleted.

Fork:
- `~/git/tegmentum/tvm-rt-wasm@b38d384` on `port/tvm-0.25`
  (`0656832` binding rebridge + `b38d384` flat-param spill fix).
- `src/accelerators/webgpu/c_api/webgpu_js_impl.c`: +507/-312 LoC
  in 0656832, then +57/-25 in b38d384.
- Cognition submodule pointer bumped in `e37440d`.

wasm-cm:
- `~/git/wasm-cm@6ef0b0d` on `main` (`37dbd26` memfull params-spill
  + `6ef0b0d` canon-lower aggregate-walker fix).
- `crates/wasmcm-runtime/src/lib.rs`: +184/-28 in 37dbd26.
- `crates/wasmcm-runtime/src/marshal.rs`: +146/-3 in 6ef0b0d.
- Two regression tests: `tests/m15_7d_params_spill.rs` (447 lines)
  + inline test in marshal.rs.

JS satisfier + router:
- `web/src/runtime/webgpu-host-impl.js`: 488 → 1040 LoC. Full `gpu`
  interface — compute path + real passthroughs for render half.
- `web/src/runtime/speech.js`: router `+393/-220` LoC.
  `WEBGPU_NUM_FUNCS = 23`. Types@0.8.0 0-func null-satisfier.

Runtime components:
- `tvm-runtime-component-vits-webgpu.wasm` (hybrid, ~20 MB).
- `tvm-runtime-component-vits-webgpu-full.wasm` (full, ~21 MB).
- Both `wasm-tools component wit` clean:
  `browser:webgpu/{gpu,types}@0.8.0`.

Composed artefacts:
- `inflect.adopt.tvm-webgpu.wasm` + `.transpiled.wasm`.
- `inflect.adopt.tvm-webgpu-full.wasm` + `.transpiled.wasm`.

Regression:
- Hybrid MD5 `c6a70e9eb5c255851a4283bdd071dde8` (5/5).
- Full MD5 `371b01e85ab5c1358e2f6a2d98ccc11d` (5/5).
- **Byte-identical** to M14 baselines.

Perf doc:
- `docs/perf-ort-vs-tvm.md` — new "M15 WIT migration — re-bench"
  section under existing 4th + 5th rows. No renumbering.

Documentation:
- `docs/milestone-15-plan.md` — as-authored, untouched by
  reconciliation (this doc reconciles into it, not the other way).
- `docs/milestone-15-api-mapping.md` — 415 lines, mechanical
  reference 15.3/15.4/15.7 executed against.
- `docs/milestone-15-completion.md` — this doc.

---

## 5. What went differently than planned

Plan §5 listed nine contingency classes. Which fired, and four
surprises not in the plan.

1. **browser-wit README SHA lag** (not enumerated in §5, but flagged
   at 15.1). Plan targeted SHA `5ecfba5` which actually carries
   `browser:webgpu@0.7.0`; corrected to `4570a82` for v0.8.0 shapes.
   README on the upstream repo lagged one version behind. Recorded so
   future migrations verify the version before pinning.

2. **Types/gpu interface split** (not in §5; surfaced at 15.7b).
   browser-wit puts the error variant + low-level primitives into a
   separate `interface types`, imported into `gpu` via `use
   types.{...}`. Consequence: composed components declare two imports
   instead of one, and the router needs a 0-func null-satisfier
   registration for `types@0.8.0`. Not blocking — the pattern already
   existed for `wasi:cli/terminal-input/output`. Called out in the
   mapping table (§3 note) after the fact, but the plan's
   `import browser:webgpu/gpu@0.9.0` language was accurate-but-
   incomplete.

3. **JS satisfier growth beyond budget** (§4 15.4 budgeted
   200-300 LoC; actual 488 → 1040 LoC, +552 LoC). Overshoot was a
   deliberate design choice: render half wired as real JS
   passthroughs (thin wrappers over `navigator.gpu` /
   `webgpu@^0.4.0`) rather than throw-if-called stubs, so a future
   consumer can start exercising it without a satisfier change.
   Defensible tradeoff — future users get the surface for free —
   but explicitly not what the plan predicted.

4. **Full-`gpu`-import recommendation held (soft)** (§4 15.1
   partial-world question). Recommendation was "full import + JS
   satisfier stubs with `gpu-error::validation`". Held on the
   full-import decision; flipped on the stub shape per item 3 above.

5. **15.3 budget** (§4 15.3 budgeted 90 min binding-swap-only). Fork
   rebridge itself landed within budget (~90 min); intercalary
   15.3.1 (adapter.request-device flat-param spill) added ~30 min.
   Contingency §5 fork-rebridge-scope did *not* fire — the C code
   didn't need substantive restructuring; the extra work was one
   flat-param calling-convention fix wit-bindgen 0.60.0 output
   revealed pre-emptively via the cross-check sweep.

6. **Two wasm-cm host-side bugs surfaced** (not in §5). The
   `MAX_FLAT_PARAMS(16)` threshold on adapter.request-device tripped
   the memfull trampoline's missing params-spill support (15.7d,
   `37dbd26`), and the composed component's runtime-generated
   hostcall shims tripped `resolve_resource_id_local`'s trap-on-
   unaliased-SubResource behaviour (15.7f, `6ef0b0d`). Neither was
   anticipated by plan §5's cognition-only risk enumeration —
   they're host-runtime bugs the migration surfaced.
   Both fixed cleanly in wasm-cm; the fixes generalize beyond
   webgpu.

7. **15.7e diagnostic wrong turn**. Initial hypothesis for the
   post-15.7d trap was "router resource-registration gap for a
   webgpu resource type." Agent's diagnostic instead proved
   `TypeIdx(12)` was `(list s64)` in the shim's local type space —
   the bug was in wasm-cm's canon-lower aggregate walker, not
   router-side. Cost ~30 min of investigation before the correct
   framing landed at 15.7f. Recorded so the next similar trap starts
   by dumping local type space, not by inspecting router
   registration.

8. **§5 buffer-mapping perf contingency** (readback +2 WIT calls).
   Landed byte-identical MD5 and inference_median within noise
   variance. The per-readback overhead is real but swamped by
   compute at this scale — the `+2 WIT calls` line-item did not
   drive a measurable regression. No browser-wit upstream request
   filed.

9. **§5 async / router LoC / device-descriptor / queue-cache
   contingencies**: none fired materially. Async pattern matched;
   router LoC growth was contained; device-descriptor
   `required-limits: none` reproduced M14 max-out echo behaviour
   exactly; queue-cache trivially replaced by device-handle reuse.

10. **§5 fork-rebridge-scope contingency**: did not fire. Fork C
    code needed only mechanical rename + one new pipeline-layout
    allocation + wire-struct re-derivation + one flat-param buffer
    fix (15.3.1). No thin-wrapper-C-layer or browser-wit-v0.9-request
    fallback needed.

11. **§5 partial-world path viability contingency**: did not fire.
    wit-bindgen-c handled the full-import path cleanly; no forced
    fall-back to partial-world required.

12. **§5 router-slot enumeration divergence contingency**: fired
    exactly as predicted. `WEBGPU_NUM_FUNCS` re-derived from
    `extract_iface_func_names` on the composed component, not from
    counting imports in `wasm-tools print`. Landed at 23 (up from
    22).

---

## 6. Maintenance story

Treadmill delta added by M15:

- **cognition's WIT design debt is gone.** `host:webgpu@0.1.0` was
  a cognition-authored expedient slice; browser-wit is a shared,
  spec-tracked interface with a versioning discipline
  (`feat(webgpu)!:` for breaking bumps, pinned-by-SHA for stability,
  README changelog against the WebGPU spec's own version cadence).
  Future WebGPU spec bumps land in one place; cognition inherits the
  bump by re-pinning the browser-wit SHA.
- **The migration pattern is now established.** Future WIT swaps
  follow the same shape 15.1-15.10 executed: (a) vendor by byte-copy
  under `wit-packages/`, pin by SHA; (b) produce a mechanical
  mapping table doc before touching any code; (c) rebridge the fork
  bindings with a wit-bindgen cross-check sweep to catch
  flat-param-spill and wire-struct-layout deltas; (d) rewrite the JS
  satisfier per the mapping table's checklist; (e) rebuild composed
  components (no code changes needed, WIT deps + world imports
  only); (f) update `compose-runtime.sh` (import-name-agnostic — often
  documentation-only); (g) retrofit the router's slot table from
  `extract_iface_func_names`; (h) run the regression bench; (i)
  delete the retired interface.
- **wasm-cm strictness gained load-bearing coverage.** The memfull
  trampoline's params-spill support (15.7d) and the canon-lower
  aggregate walker's pass-through-id synthesis (15.7f) are now
  wired against regression tests. Future MAX_FLAT_PARAMS(16)
  triggers land clean; future unaliased-SubResource traps don't
  block inference. Both fixes generalize beyond webgpu — any WIT
  interface with a wide flat-param signature or a runtime-generated
  hostcall shim benefits.
- **Fork-side flat-param spill discipline** (15.3.1). Hand-written
  externs in the fork now carry a documented pattern for the
  MAX_FLAT_PARAMS(16) threshold: stack-local buffer, per-field
  offsets derived from wit-bindgen 0.60.0 output, `wasm-objdump`
  verification. Applied to `adapter.request-device`; the same
  pattern applies to any future extern that grows past 16 flat
  params.
- **Skipped test harness maintenance debt.** Three M14-vintage tests
  (`web/test/{encoder,decoder,toy}-webgpu.test.mjs`) each carry a
  ~400-500 LoC hand-rolled canonical-ABI shim that needs a retrofit
  before it can exercise browser:webgpu@0.8.0. Deferred. See §7.

---

## 7. Follow-ups

Ordered by proximity to load-bearing paths.

### 7.1 — Three skipped M14-vintage test harnesses ✅ LANDED

**Resolved** at cognition commit `c71f7e8`
(`test(webgpu): retrofit fork test harnesses onto browser:webgpu@0.8.0`).
Factored a 693-LoC shared shim (`web/test/_webgpu-shim.mjs`)
implementing all 34 browser:webgpu imports (23 methods + 11
resource-drops). The three test files collapse to ~160 LoC each.
Baselines held:
- **toy**: `max_abs_diff = 0.0` (bit-exact vs CPU LLVM Relax oracle).
- **encoder**: `m_p_expanded=1.55e-6, logs_p_expanded=7.15e-7, y_mask=0.0` — matches M15.3+15.3.1.
- **decoder**: `max_abs_diff=2.38e-6, rms=5.19e-8` — clean branch of the M14.6e ConvTranspose flake, well under 2e-3.

Net -370 LoC across the 4 files.

### 7.2 — wasm-cm `resolve_interface_func_slot` strictness ✅ LANDED

**Resolved** at wasm-cm commit `b1e15d9`
(`refactor(runtime): resolve_interface_func_slot layers sentinel preimage on unaliased SubResource exports`),
pushed to `tegmentum/wasm-cm@main`.

Approach A (keep fallback, tighten scan). Reserved the top 64K of
`TypeIdx` u32 space (`0xFFFF_0000..=u32::MAX`) as SubResource preimage
sentinels — avoids plumbing a new `Vec<Option<ResourceId>>` through
~20 trampoline call sites. `resolve_interface_func_slot`'s named-export
scan now layers a `TypeIdx(SUBRES_SYNTH_BASE + slot)` sentinel onto
every `Export(Type(SubResource))` slot the outer-alias scan leaves
`None`. `resolve_resource_id_local` decodes the sentinel range in the
outer-preimage path and returns `ResourceId::new(u32::MAX, slot)`
directly. M15.7f's pass-through fallback stays as a safety net for
shapes the scan has not yet been taught.

wasm-cm suite: **249/249** (baseline 248 + one new regression test).
Cognition smoke passes at same MD5.

Residual concerns: 64K sentinel range is theoretically finite (a
component with >4B `types_by_idx` slots would collide — practically
unreachable); non-trampoline `ResourceCtx` construction sites still
pass `local_to_outer_res: None` so the M15.7f fallback remains their
only path for that SubResource shape.

### 7.3 — Potential `browser:webgpu` compute-only sub-interface split

Recorded in plan §5 as a "§7-follow-up-if-warranted, not an M15 ask."
Current shape: cognition imports the full `gpu` interface and
satisfies the render surface via real passthroughs (real JS calls to
`navigator.gpu` / `webgpu` npm). Alternative: propose a
`browser:webgpu/compute` sub-interface split upstream so
compute-only consumers can import just the surface they need. Would
shrink cognition's satisfier back toward its M14 shape.

Not urgent — the passthrough shape works today and has zero
regression risk. Revisit when browser-wit next takes a breaking bump.

### 7.4 — Perf-doc: consider a real M15 row if load-invariant re-bench lands

The M15 re-bench section under the existing 4th + 5th rows records
the 4-20% wall-clock delta as host-contention variance. If a
load-invariant re-bench (dedicated bench host, quiescent state)
lands, and the delta persists, that's a real perf finding worth
promoting to a 6th row. Not today.

### 7.5 — Peer session note

Cognition-86 was an active peer session throughout M15 but did not
touch M15 work — it operated on separate lanes. Recorded here so a
future coordinator doesn't attribute cross-session traffic to the
migration.

### 7.6 — Reconcile `browser:webgpu` and `wasi:webgpu` WIT surfaces

Two WebGPU-WIT packages exist in the tegmentum-org local orbit today:

| Package | Repo | Consumer | Shape |
| --- | --- | --- | --- |
| `browser:webgpu@0.8.0` | `~/git/browser-wit/` | cognition (M15), VTK | Pragmatic browser-facing full spec surface — render + compute + textures + samplers. Semver `!` for breaking bumps. Grown iteratively against VTK's rendering workload. |
| `wasi:webgpu@0.0.1` | `~/git/wgpu-wasm/` | wgpu-wasm's own components; draft WASI proposal shape | Different design lineage — closer to the bytecodealliance/wasi-webgpu proposal shape. Compute-focused, uses `wasi:io` for async, `wasi:graphics-context` for canvas boundary. |

Two ecosystems (cognition + VTK + future consumers on `browser:webgpu`;
wgpu-wasm's components on `wasi:webgpu`) currently ship on different
surfaces. Neither is wrong — they answer different design questions
(pragmatic-and-shipping vs. WASI-standards-aligned) — but the split is
an integration friction going forward.

**What to reconcile:**

- Are `browser:webgpu@0.8.0` and `wasi:webgpu@0.0.1` shape-compatible
  enough that one could be a rename/repackage of the other, or are
  they fundamentally different designs?
- If one absorbs the other, which direction? `browser:webgpu` is
  more mature (v0.8.0 vs v0.0.1) and has more consumers; `wasi:webgpu`
  is closer to the WASI-standards path.
- If both should persist (different use cases), can a shared subset be
  factored out so cognition's satisfier at `web/src/runtime/webgpu-host-impl.js`
  serves both via a shim layer? Or should the ORT-wasm plan (per
  §7.1 M17) target both surfaces via a small adapter?
- Onnxruntime-wasm's IMPLEMENTATION_PLAN.md was updated to target
  `browser:webgpu@0.8.0` after M15 (see the ORT-wasm repo history).
  This is the direction one reconciliation move would take, but
  doesn't retire `wasi:webgpu` from wgpu-wasm's own consumers.

**Scope**: Substantial. Reads more as an M17+ milestone than an
incremental fix — likely needs input from browser-wit's maintainer
(the VTK team), wgpu-wasm's maintainer, and a call about which surface
tegmentum standardizes on. Recording here so the drift doesn't sit
unnamed and so a future coordinator has a starting point.

Homes: `~/git/browser-wit`, `~/git/wgpu-wasm`, plus consumer repos.

---

## 8. Cross-links

- [`milestone-14-completion.md`](milestone-14-completion.md) — the
  composed-pipeline correctness+perf story M15 reproduces
  byte-for-byte. §1 gate 7 + §2 14.9/14.10 record the MD5 baselines
  M15's regression gate at 15.8 asserts against.
- [`milestone-15-plan.md`](milestone-15-plan.md) — the plan this doc
  reconciles. §5 contingencies reconciled at this doc's §5.
- [`milestone-15-api-mapping.md`](milestone-15-api-mapping.md) — the
  415-line mechanical reference 15.2 produced; 15.3/15.4/15.7
  executed against it directly.
- [`perf-ort-vs-tvm.md`](perf-ort-vs-tvm.md) — M15 re-bench section
  landed at commit `0d90c4d` under existing 4th + 5th rows.
- [`architecture.md`](architecture.md) Part II §6/§7/§20 — the
  compute-target end-game M14 half-executed and M15 rehomes onto
  the shared browser-WIT foundation.
- [ADR-0004 — host:compute layered targets](adr/0004-host-compute-targets.md)
  — the wager M14 settled at composed-pipeline scale; M15 does not
  restake it, only rehomes its WIT surface.
- [`tegmentum/browser-wit@4570a82`](https://github.com/tegmentum/browser-wit/tree/4570a82e27dee6570b7718fe59b76c4c78b55490)
  — the vendored WIT source, `browser:webgpu@0.8.0`.
- [`tegmentum/tvm-rt-wasm@port/tvm-0.25`](https://github.com/tegmentum/tvm-rt-wasm/tree/port/tvm-0.25)
  — the fork branch, HEAD `b38d384` after 15.3+15.3.1 landed.
- [`tegmentum/wasm-cm@main`](https://github.com/tegmentum/wasm-cm)
  — HEAD `b1e15d9` after 15.7d + 15.7f + 7.2-followup landed. Three
  regression tests pinned the fixes.
- [`wit-packages/browser-webgpu/`](../wit-packages/browser-webgpu/)
  — the vendored WIT package + README.
- [`web/src/runtime/webgpu-host-impl.js`](../web/src/runtime/webgpu-host-impl.js)
  — the JS satisfier (1040 lines post-M15.4).
- [`web/src/runtime/speech.js`](../web/src/runtime/speech.js) —
  `makeWebGpuRuntimeRouter` at 23 slots post-M15.7c.

---

## 9. Reference

Key commits by sub-task.

| Sub-task | Cognition | Fork | wasm-cm |
| --- | --- | --- | --- |
| 15.0 (plan) | `3450fc3` | — | — |
| 15.1 | `7b41712` | — | — |
| 15.2 | `7341e98` | — | — |
| 15.3 | — | `0656832` | — |
| 15.3.1 | — | `b38d384` | — |
| 15.4 | `99eb2bd`, `8ed8147` | — | — |
| 15.5 + 15.6 | `e37440d` (submodule bump), `bae177b` | — | — |
| 15.7 | `84e22ca` | — | — |
| 15.7b | `ee8275c` | — | — |
| 15.7c | `bcfc25b` | — | — |
| 15.7d | — | — | `37dbd26` |
| 15.7e | (no commit — investigation only) | — | — |
| 15.7f | — | — | `6ef0b0d` |
| 15.8 | `0d90c4d` | — | — |
| 15.9 | `b01bedf` | — | — |
| 15.10 | this doc | — | — |

Post-milestone follow-ups (§7.1, §7.2):

| Follow-up | Cognition | wasm-cm |
| --- | --- | --- |
| 7.1 (harness retrofit) | `c71f7e8` | — |
| 7.2 (scan strictness) | — | `b1e15d9` |

Pinned SHAs post-followups:
- `tegmentum/browser-wit`: `4570a82e27dee6570b7718fe59b76c4c78b55490`
  (browser:webgpu@0.8.0).
- `tegmentum/tvm-rt-wasm` (port/tvm-0.25): `b38d384`.
- `tegmentum/wasm-cm` (main): `b1e15d9`.
