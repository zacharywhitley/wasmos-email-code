# Milestone 15 — `host:webgpu` → `browser:webgpu` API mapping

**Purpose.** Mechanical reference for [Milestone 15.3](milestone-15-plan.md)
(fork C rebridge) and 15.4 (JS satisfier rewrite). Every rename,
resource-shape change, and semantic delta between cognition's retiring
`host:webgpu@0.1.0` and the vendored `browser:webgpu@0.8.0` is
enumerated below so 15.3/15.4 can be executed without re-deriving the
diff.

**Source (retiring).** `wit-packages/host-webgpu/wit/webgpu.wit` —
`package host:webgpu@0.1.0; interface webgpu` — 394 lines, 11
resources, 22 invoked methods (+ 1 declared-not-invoked: `buffer.size`).
Authored M14.2 as an expedient compute-only slice.

**Target (vendored M15.1).** `wit-packages/browser-webgpu/wit/webgpu.wit`
— `package browser:webgpu@0.8.0; interface gpu` — 1482 lines, 20
resources, ~60 non-drop methods across the full render + compute
surface. Pinned to `tegmentum/browser-wit` commit `4570a82`.

**Scope.** Compute-only per the M15 non-goals (plan §1). Render /
canvas / texture / sampler / render-bundle methods are present in the
imported world (single-import discipline) but never called from the
cognition path; they are enumerated here in §4 for completeness and
tagged `not required (render-side)` unless otherwise noted.

**How to read the tables.**
- `host:webgpu` column names the entity in the retiring interface.
- `browser:webgpu` column names its counterpart in the target
  interface (or `—` if none exists / the concept dissolved).
- The pattern-change column calls out whether the migration is a pure
  rename (`R`), a signature change (`S`), a resource-shape
  restructure (`X`), a semantic behavior change (`B`), or new/dropped
  (`+` / `−`). Multi-tags stack (`R+S`, `X+B`).

Downstream fork commit + JS satisfier commit reference this doc by
section+row.

---

## 1. Resource-shape changes (structural)

The seven headline structural deltas the plan doc §5 called out,
verified against both WIT files.

| # | `host:webgpu@0.1.0` | `browser:webgpu@0.8.0` | Change | Notes |
| --- | --- | --- | --- | --- |
| 1.1 | `resource queue` (own resource, minted via `device.queue() -> queue`) | *dissolved* — queue methods live on `device` directly | X | `queue.write-buffer` → `device.queue-write-buffer`; `queue.submit` → `device.submit`. Fork's cached `dev->queue_h` goes away. One resource + [resource-drop] slot removed. |
| 1.2 | `buffer.get-mapped-range: func(offset, size) -> result<list<u8>, webgpu-error>` (returns bytes directly) | `buffer.get-mapped-range: func(offset, size) -> result<mapped-range, gpu-error>` + new `resource mapped-range { byte-size; read(offset, size) -> list<u8>; write(offset, data) -> result<_, gpu-error>; }` | X+B | Readback becomes two WIT calls per range: `get-mapped-range` returns a handle; caller then invokes `mapped-range.read(...)` to pull bytes; explicit `[resource-drop]mapped-range` follows. Plan §5 buffer-mapping-perf contingency lives here. |
| 1.3 | `compute-pipeline-descriptor { module, entry-point, bind-group-layouts: list<borrow<bind-group-layout>> }` — pipeline layout inlined | `compute-pipeline-descriptor { compute: compute-state { module, entry-point }, layout: pipeline-layout-option }` + `variant pipeline-layout-option { auto, explicit(borrow<pipeline-layout>) }` + new `resource pipeline-layout` created via `device.create-pipeline-layout(list<borrow<bind-group-layout>>)` | X | Callers now allocate `pipeline-layout` separately, then wrap it in `pipeline-layout-option::explicit(...)`. One new resource + [resource-drop] slot + create method. Fork's `WGPU_FunctionCreate` grows one extern call before `create-compute-pipeline`. |
| 1.4 | `record bind-group-layout-entry { binding: u32, kind: binding-kind, has-dynamic-offset: bool, min-binding-size: u64 }` where `variant binding-kind { storage-buffer, read-only-storage-buffer, uniform-buffer }` | `record bind-group-layout-entry { binding: u32, visibility: shader-stage, ty: binding-type }` where `flags shader-stage { vertex, fragment, compute }` and `variant binding-type { buffer(buffer-binding-layout), sampler(...), texture(...), storage-texture(...) }` with `record buffer-binding-layout { %type: buffer-binding-type, has-dynamic-offset: bool, min-binding-size: option<u64> }` and `enum buffer-binding-type { uniform, storage, read-only-storage }` | X+S | Flat 16-byte record becomes nested variant. Cognition sets `visibility = shader-stage::{compute}` explicitly, wraps buffer entries in `binding-type::buffer(buffer-binding-layout{...})`. Enum renames: `storage-buffer`→`storage`, `read-only-storage-buffer`→`read-only-storage`, `uniform-buffer`→`uniform`. `min-binding-size` becomes `option<u64>` (cognition passes `none` where it passed `0`). |
| 1.5 | `record bind-group-entry { binding: u32, buffer: borrow<buffer>, offset: u64, size: option<u64> }` — buffer field inlined | `record bind-group-entry { binding: u32, %resource: binding-resource }` where `variant binding-resource { buffer(buffer-binding), sampler(borrow<sampler>), texture-view(borrow<texture-view>) }` and `record buffer-binding { buffer: borrow<buffer>, offset: u64, size: option<u64> }` | X+S | Buffer/offset/size flat fields wrap into `binding-resource::buffer(buffer-binding{...})`. Fork's `wgpu_bg_entry_wire` 32-byte struct changes shape (variant discriminator + tail padding — reconfirm offsets against wit-bindgen-c output). |
| 1.6 | `adapter.request-device: func() -> result<own<device>, webgpu-error>` — no descriptor | `adapter.request-device: func(desc: device-descriptor) -> result<own<device>, gpu-error>` with `record device-descriptor { required-features: list<string>, required-limits: option<limits> }` and `record limits { max-texture-dimension-d1, ..., max-storage-buffer-binding-size, ..., max-compute-workgroups-per-dimension }` (13 fields) | X+S+B | Callers must pass a descriptor. Cognition passes `{required-features: [], required-limits: none}` for v0.1-v0.7 parity per browser-wit's own migration note. Fork's `WGPU_DeviceGet` grows one argument at the extern boundary. See plan §5 device-descriptor contingency: yanghaku's "echo adapter.limits back as requiredLimits" pattern the JS satisfier currently implements is NOT reproducible verbatim through `required-limits: none` — the JS satisfier will instead construct a real `limits` record from adapter.limits and pass `some(limits)`. |
| 1.7 | `variant webgpu-error { not-supported(string), validation(string), out-of-memory(string), device-lost(string), internal-error(string) }` — 5 arms | `variant gpu-error { validation(string), out-of-memory(string), internal(string), device-lost(string), other(string) }` — 5 arms | R+S | Arm-count identical but arms don't line up 1:1. Mapping: `not-supported → other`; `internal-error → internal`; `validation`, `out-of-memory`, `device-lost` line up by name. Fork's `wgpu_wit_forward_error` error-string routing stays the same shape; JS satisfier's `webgpuError('not-supported', ...)` calls at `requestAdapter` / `requestDevice` need arm-relabel to `'other'` (or, better, split — no-adapter is `option::none` on request-adapter's new signature, so the `not-supported`-flavored path largely dissolves). |

Also worth noting (below the seven-headline threshold but structural):

| 1.8 | *fixed* to `high-performance` request; no descriptor exposed | `request-adapter: func(options: adapter-options) -> option<adapter>` with `record adapter-options { power-preference: option<power-preference>, force-fallback-adapter: bool }` and `enum power-preference { low-power, high-performance }` — result type is `option<adapter>` not `result<option<adapter>, ...>` | X+S+B | Free-function grows required parameters. Signature also collapses from `result<option<adapter>, webgpu-error>` to just `option<adapter>` — adapter-availability errors dissolve into "no adapter", non-availability errors have nowhere to surface. Cognition's `webgpuError('not-supported', ...)` path on request-adapter goes away; the failure becomes a plain `none`. |

---

## 2. Method renames (mechanical)

Every method on either side. `S` = signature-change flag on top of
the rename; `R` = pure rename or 1:1-shape carryover.

### 2a. Free-functions on the top-level interface

| `host:webgpu.webgpu` | `browser:webgpu.gpu` | Change |
| --- | --- | --- |
| `request-adapter() -> result<option<adapter>, webgpu-error>` | `request-adapter(options: adapter-options) -> option<adapter>` | S (see row 1.8) |
| — | `preferred-canvas-format() -> texture-format` | + (render-only) |

### 2b. `adapter` methods

| `host:webgpu` | `browser:webgpu` | Change |
| --- | --- | --- |
| `request-device() -> result<device, webgpu-error>` | `request-device(desc: device-descriptor) -> result<device, gpu-error>` | S (see row 1.6) |
| — | `info() -> adapter-info` | + (v0.8 addition, not required; log-only) |

### 2c. `device` methods

| `host:webgpu` | `browser:webgpu` | Change |
| --- | --- | --- |
| `create-buffer(descriptor: buffer-descriptor) -> result<buffer, webgpu-error>` | `create-buffer(desc: buffer-descriptor) -> result<buffer, gpu-error>` | R (`buffer-descriptor` shape identical: `size: u64`, `usage: buffer-usage`, `mapped-at-creation: bool`. `buffer-usage` flags expand — see §3) |
| `create-shader-module(wgsl-source: string) -> result<shader-module, webgpu-error>` | `create-shader-module(wgsl: string) -> result<shader-module, gpu-error>` | R |
| `create-compute-pipeline(descriptor: compute-pipeline-descriptor) -> result<compute-pipeline, webgpu-error>` | `create-compute-pipeline(desc: compute-pipeline-descriptor) -> result<compute-pipeline, gpu-error>` | S (descriptor shape changed — see row 1.3) |
| `create-bind-group-layout(entries: list<bind-group-layout-entry>) -> result<bind-group-layout, webgpu-error>` | `create-bind-group-layout(desc: bind-group-layout-descriptor) -> result<bind-group-layout, gpu-error>` where `record bind-group-layout-descriptor { entries: list<bind-group-layout-entry> }` | S (entries wrapped in a descriptor record; entry shape changed — see row 1.4) |
| `create-bind-group(descriptor: bind-group-descriptor) -> result<bind-group, webgpu-error>` | `create-bind-group(desc: bind-group-descriptor) -> result<bind-group, gpu-error>` | S (descriptor's `entries` shape changed — see row 1.5; `layout: borrow<bind-group-layout>` unchanged) |
| `create-command-encoder() -> result<command-encoder, webgpu-error>` | `create-command-encoder() -> command-encoder` | B (no `result` wrapper; browser-wit contract: this call cannot fail at the spec level. Fork/JS drops `result` unwrap.) |
| `queue() -> queue` | — | − (queue resource dissolved, see row 1.1) |
| — | `queue-write-buffer(buf: borrow<buffer>, buffer-offset: u64, data: list<u8>)` | + (was `queue.write-buffer`; also, no `result` wrapper — fire-and-forget) |
| — | `submit(buffers: list<command-buffer>)` | + (was `queue.submit`; no `result` wrapper) |
| — | `create-pipeline-layout(layouts: list<borrow<bind-group-layout>>) -> result<pipeline-layout, gpu-error>` | + (see row 1.3) |
| — | `on-submitted-work-done() -> work-done-status` | + (v0.8, not required today; potential barrier use later) |
| — | `create-render-pipeline`, `create-texture`, `create-sampler`, `create-render-bundle-encoder`, `get-canvas-context` | + (all render-side, not required) |

### 2d. `buffer` methods

| `host:webgpu` | `browser:webgpu` | Change |
| --- | --- | --- |
| `size() -> u64` | `size() -> u64` | R (declared both sides; JS satisfier's `bufferSize` continues; router still doesn't invoke — WEBGPU_NUM_FUNCS stayed 22 in M14 by dropping this) |
| `map-async(mode: map-mode, offset: u64, size: u64) -> result<_, webgpu-error>` | `map-async(mode: map-mode, offset: u64, size: u64) -> result<_, gpu-error>` | R (`map-mode` flags shape identical: `read`, `write`) |
| `get-mapped-range(offset: u64, size: u64) -> result<list<u8>, webgpu-error>` | `get-mapped-range(offset: u64, size: u64) -> result<mapped-range, gpu-error>` | X+B (see row 1.2; readback splits into two calls) |
| `unmap()` | `unmap()` | R |
| `destroy()` | `destroy()` | R |
| — | `usage() -> buffer-usage` | + (not required — cognition tracks usage host-side already) |

### 2e. `mapped-range` methods (new resource)

| `host:webgpu` | `browser:webgpu` | Change |
| --- | --- | --- |
| — | `byte-size() -> u64` | + (see row 1.2; convenience; cognition passes sizes explicitly) |
| — | `read(offset: u64, size: u64) -> list<u8>` | + (this is where the bytes flow after `get-mapped-range` in the new shape) |
| — | `write(offset: u64, data: list<u8>) -> result<_, gpu-error>` | + (mirror of read; cognition may exercise on `mapped-at-creation` upload paths if introduced later — not on current DtoH readback path) |

### 2f. `command-encoder` methods

| `host:webgpu` | `browser:webgpu` | Change |
| --- | --- | --- |
| `begin-compute-pass() -> result<compute-pass, webgpu-error>` | `begin-compute-pass() -> compute-pass-encoder` | R+S+B (also renamed resource type: `compute-pass` → `compute-pass-encoder`; no `result` wrapper — fork/JS drops the error path) |
| `copy-buffer-to-buffer(source, source-offset, destination, destination-offset, size) -> result<_, webgpu-error>` | `copy-buffer-to-buffer(src, src-offset, dst, dst-offset, size)` (returns unit) | S+B (parameter names shortened; no `result` wrapper — fire-and-forget per browser-wit) |
| `finish() -> result<command-buffer, webgpu-error>` | `finish() -> command-buffer` | B (no `result` wrapper) |
| — | `begin-render-pass`, `copy-buffer-to-texture`, `copy-texture-to-buffer` | + (not required) |

### 2g. `compute-pass` (host) → `compute-pass-encoder` (browser) methods

| `host:webgpu`.`compute-pass` | `browser:webgpu`.`compute-pass-encoder` | Change |
| --- | --- | --- |
| `set-pipeline(pipeline: borrow<compute-pipeline>)` | `set-pipeline(pipeline: borrow<compute-pipeline>)` | R |
| `set-bind-group(index: u32, group: borrow<bind-group>)` | `set-bind-group(index: u32, group: borrow<bind-group>, dynamic-offsets: list<u32>)` | S (new required `dynamic-offsets` parameter; cognition passes empty list — no dynamic-offset bindings on TVM path) |
| `dispatch-workgroups(x: u32, y: u32, z: u32)` | `dispatch-workgroups(x: u32, y: u32, z: u32)` | R (parameter names shortened; positional shape identical) |
| `end()` | `%end()` | R (WIT-keyword escape only; both codegen to `end` in bindings) |
| — | `dispatch-workgroups-indirect(indirect-buffer: borrow<buffer>, indirect-offset: u64)` | + (not required today; potential use later) |

### 2h. `queue` methods (host-side; migrated to `device` browser-side — see row 1.1)

| `host:webgpu`.`queue` | `browser:webgpu`.`device` | Change |
| --- | --- | --- |
| `write-buffer(destination, destination-offset, data) -> result<_, webgpu-error>` | `queue-write-buffer(buf, buffer-offset, data)` | X+B (host method migrates; no `result` wrapper on browser side) |
| `submit(commands: list<command-buffer>) -> result<_, webgpu-error>` | `submit(buffers: list<command-buffer>)` | X+B (host method migrates; no `result` wrapper) |

### 2i. Resource-drop slots

Every `own`ed resource has a matching `[resource-drop]X` import
slot in the linker set. Host side: 11 drops
(`adapter, device, buffer, shader-module, compute-pipeline,
bind-group-layout, bind-group, command-encoder, command-buffer,
compute-pass, queue`). Browser side: 20 drops (11 above minus
`queue` plus 10 render-adjacent:
`mapped-range, pipeline-layout, canvas-context, texture,
texture-view, sampler, render-pipeline, render-pass-encoder,
render-bundle, render-bundle-encoder, compute-pass-encoder`
— note: `compute-pass` renamed to `compute-pass-encoder`). Net: −1
+10 = +9 drop slots.

### 2j. Method count summary

- **`host:webgpu` invoked** (matches `WEBGPU_NUM_FUNCS = 22`): 22 methods + 11 drop slots.
- **`host:webgpu` declared but unrouted**: 1 (`buffer.size`).
- **`browser:webgpu` (compute-relevant, cognition path)**: ~24 methods (22 renames + `create-pipeline-layout` + `mapped-range.read`) + 13 drop slots (12 compute-side + `mapped-range` drop; render-side drops present but unused).
- **`browser:webgpu` full interface if imported entire**: ~60 non-drop methods + 20 drop slots. Router slot table grows to ~80 entries under the full-import path 15.1 recommended. Per plan §5 router-slot enumeration contingency, `extract_iface_func_names` on the composed component drives the final count.

---

## 3. Type renames (records, enums, flags, variants)

Type-level renames (records, enums, flags, variants) that either
side names differently. Row order matches §2's traversal order.

| `host:webgpu` | `browser:webgpu` | Change |
| --- | --- | --- |
| `variant webgpu-error { not-supported, validation, out-of-memory, device-lost, internal-error }` | `variant gpu-error { validation, out-of-memory, internal, device-lost, other }` (moved into sub-interface `types`, imported into `gpu` via `use types.{gpu-error}`) | R+S (see row 1.7 for arm mapping) |
| `flags buffer-usage { map-read, map-write, copy-src, copy-dst, storage, uniform }` — 6 flags | `flags buffer-usage { map-read, map-write, copy-src, copy-dst, index, vertex, uniform, storage, indirect, query-resolve }` — 10 flags | S (additive; cognition uses only the 6 shared flags. Bit-position ordering differs — order matters for the bindgen-emitted flag values. Fork's `WGPU_USAGE_*` enum needs re-derivation from the browser side's declaration order: browser puts `index/vertex` between `copy-dst` and `uniform`, so `storage`'s bit shifts from `1<<4` to `1<<7` and `uniform` from `1<<5` to `1<<6`. Verify against wit-bindgen-c output; do not hand-derive.) |
| `flags map-mode { read, write }` | `flags map-mode { read, write }` | R (identical) |
| `variant binding-kind { storage-buffer, read-only-storage-buffer, uniform-buffer }` | `variant binding-type { buffer(buffer-binding-layout), sampler(...), texture(...), storage-texture(...) }` — outer variant; inner `enum buffer-binding-type { uniform, storage, read-only-storage }` carries the specific kind | X+S (see row 1.4) |
| `record bind-group-layout-entry { binding, kind, has-dynamic-offset, min-binding-size }` | `record bind-group-layout-entry { binding, visibility, ty }` | X+S (see row 1.4; `visibility: shader-stage` is new required field) |
| — | `flags shader-stage { vertex, fragment, compute }` | + (cognition passes `{compute}`) |
| `record bind-group-entry { binding, buffer, offset, size }` | `record bind-group-entry { binding, %resource }` where `%resource: binding-resource` | X+S (see row 1.5) |
| — | `variant binding-resource { buffer(buffer-binding), sampler(borrow<sampler>), texture-view(borrow<texture-view>) }` | + |
| — | `record buffer-binding { buffer, offset, size }` | + (formerly inlined into `bind-group-entry`) |
| `record buffer-descriptor { size, usage, mapped-at-creation }` | `record buffer-descriptor { size, usage, mapped-at-creation }` | R (identical, modulo `buffer-usage` flag re-ordering — see row above) |
| `record compute-pipeline-descriptor { module, entry-point, bind-group-layouts }` | `record compute-pipeline-descriptor { compute: compute-state, layout: pipeline-layout-option }` + `record compute-state { module, entry-point }` + `variant pipeline-layout-option { auto, explicit(borrow<pipeline-layout>) }` | X+S (see row 1.3) |
| `record bind-group-descriptor { layout, entries }` | `record bind-group-descriptor { layout, entries }` | R (shape identical; only `entries[i]` element shape changed per row 1.5) |
| — | `record device-descriptor { required-features, required-limits }` | + (see row 1.6) |
| — | `record limits { max-texture-dimension-d1, ..., max-compute-workgroups-per-dimension }` (13 fields) | + (subset of GPUSupportedLimits) |
| — | `record adapter-info { vendor, architecture, device, description }` | + (v0.8 addition, `adapter.info()`) |
| — | `enum work-done-status { success, error, unknown }` | + (v0.8 addition) |
| — | `record adapter-options { power-preference, force-fallback-adapter }`, `enum power-preference { low-power, high-performance }` | + (see row 1.8) |

Note: the browser side puts the 5-arm error variant and a few
low-level primitives (`color, extent3d, origin3d, texture-aspect,
texture-format`) into a separate `interface types`, imported into
`interface gpu` via a leading `use types.{...}`. Cognition's world
declaration will need the `use` clause in the guest world (or an
implicit re-import if the world imports both `types` and `gpu`).

---

## 4. New methods in browser:webgpu (not in host:webgpu)

Enumerated so 15.4 knows what to stub. Grouped by "cognition needs
it" vs "cognition doesn't but must stub" (per plan 15.1 full-import
recommendation).

### 4a. Cognition needs (compute path)

| Method | Reason |
| --- | --- |
| `device.create-pipeline-layout(list<borrow<bind-group-layout>>) -> result<pipeline-layout, gpu-error>` | Structural — see row 1.3. New call in fork's `WGPU_FunctionCreate`. |
| `mapped-range.read(offset, size) -> list<u8>` | Structural — see row 1.2. New call in fork's `WGPU_MemoryCopyDtoH` per readback. |
| `[resource-drop]mapped-range` | Structural — required drop slot. |
| `[resource-drop]pipeline-layout` | Structural — required drop slot for the new resource. |
| `[resource-drop]compute-pass-encoder` | Renamed from `[resource-drop]compute-pass`. Same slot, different name string in the linker set. |

### 4b. Nice-to-have (not needed for M15 correctness)

| Method | Note |
| --- | --- |
| `adapter.info() -> adapter-info` | Diagnostic; JS satisfier can implement (v0.8 `GPUAdapterInfo` shape). Could feed a startup log. |
| `device.on-submitted-work-done() -> work-done-status` | Potential barrier for future perf work; cognition already gets equivalent from JSPI's synchronous drain on `queue.writeBuffer`/`getMappedRange`. Stub. |
| `gpu.preferred-canvas-format() -> texture-format` | Render-only. Stub with any texture-format. |

### 4c. Not required (render-side / canvas-side / sampler-side)

Stub in JS satisfier: return `gpu-error::validation("not routed in
cognition")` for methods returning `result<_, gpu-error>`; return an
inert placeholder handle for `-> resource` methods so a call reaches
the descriptor-decoder before failing (or trap outright — safer to
trap on the unused surface, catches accidental invocation early).

- `device.create-render-pipeline`
- `device.create-render-bundle-encoder`
- `device.create-texture`
- `device.create-sampler`
- `device.get-canvas-context`
- `command-encoder.begin-render-pass`
- `command-encoder.copy-buffer-to-texture`
- `command-encoder.copy-texture-to-buffer`
- `render-pass-encoder.*` — 8 methods
- `render-bundle-encoder.*` — 7 methods
- `canvas-context.configure`, `canvas-context.get-current-texture`
- `texture.create-view`, `texture.destroy`, `texture.size`, `texture.format`
- `compute-pass-encoder.dispatch-workgroups-indirect` (compute-side but unused)
- `buffer.usage()` (compute-side but unused — cognition tracks usage host-side)
- Plus all render-side [resource-drop] slots: `render-pipeline, texture, texture-view, canvas-context, sampler, render-pass-encoder, render-bundle, render-bundle-encoder`.

**Count.** ~35 stub methods + ~8 stub resource-drop slots on the JS
satisfier. Trivial code (message-return each) but they populate the
router's slot table. Router-slot growth from 22 → ~60+ non-drop slots
matches plan §5 router-slot enumeration warning; growth budget +200
LoC on router body is realistic.

---

## 5. Missing methods in browser:webgpu (were in host:webgpu)

**Empty.** Every method cognition invokes in `host:webgpu@0.1.0` has a
counterpart in `browser:webgpu@0.8.0`, once the `queue` resource
collapse (row 1.1) is followed through and the `get-mapped-range`
two-call sequence (row 1.2) is threaded. No M15b upstream request
against browser-wit is required for correctness.

The only close call: `queue` as an independently-cached handle is
gone. Cognition's fork caches `dev->queue_h` at device init and reuses
it across every submit / write-buffer call — that pattern is trivially
replaced by "call `device.submit(...)` / `device.queue-write-buffer(...)`
directly using `dev->device_h`". Plan §5 queue-cache-collapse item is
resolved as "no cache needed" — the device handle is the cache.

---

## 6. Semantic / behavioral changes

Not just names — deltas where the same concept works differently at
the call-sequence level.

| # | Concept | `host:webgpu` behavior | `browser:webgpu` behavior | Implication |
| --- | --- | --- | --- | --- |
| 6.1 | Buffer readback | `map-async → get-mapped-range (list<u8>) → unmap` (3 WIT calls) | `map-async → get-mapped-range (mapped-range) → mapped-range.read (list<u8>) → mapped-range drop → unmap` (5 WIT calls) | +2 WIT calls per readback. Per plan §5, profile at 15.8 — if delta >10% wall, file browser-wit issue proposing a `buffer.read-mapped-range` convenience. Not blocking. |
| 6.2 | `request-device` shape | No descriptor; JS satisfier internally reads `adapter.limits` and echoes the max-out set as `requiredLimits` (yanghaku's original pattern) | Explicit `device-descriptor` with `required-features: list<string>` and `required-limits: option<limits>` | Fork's `WGPU_DeviceGet` extern grows one parameter. JS satisfier's max-out limits pattern moves guest-side: either the fork passes a real `limits` record derived from `adapter.info` (requires extra call), or the JS satisfier keeps the max-out pattern when receiving `required-limits: none` and treats `some(limits)` as an explicit-only override. Recommendation: JS satisfier keeps the max-out pattern on `none` for behavioral parity; fork passes `none`. |
| 6.3 | `command-encoder.copy-buffer-to-buffer` | Returns `result<_, webgpu-error>` — fork checks and forwards on error | Returns unit — fork drops the check | Fork's error-check block after each `copy-buffer-to-buffer` extern call goes away. Simpler code; validation errors from bad offsets surface later at `queue.submit` time (browser-wit's fire-and-forget contract). |
| 6.4 | `command-encoder.finish` | Returns `result<command-buffer, webgpu-error>` | Returns `command-buffer` | Same shape as 6.3 — drops the result unwrap. |
| 6.5 | `device.create-command-encoder` | Returns `result<command-encoder, webgpu-error>` | Returns `command-encoder` | Same shape — drops the result unwrap. |
| 6.6 | `queue-write-buffer` / `submit` on device | Was on `queue` resource; returns `result<_, webgpu-error>` | Now on `device` resource; returns unit | Two shape changes at once: methods migrate off the dissolved `queue` resource + shed their `result` wrappers. Fork's ret-area checks after `queue-write-buffer` / `queue-submit` calls all disappear. |
| 6.7 | Compute-pass `set-bind-group` | 2-parameter `(index, group)` — no dynamic offsets | 3-parameter `(index, group, dynamic-offsets: list<u32>)` | Cognition never uses dynamic offsets; the C bridge passes an empty list. JS satisfier ignores the list length. |
| 6.8 | `compute-pass` handle type name | `compute-pass` | `compute-pass-encoder` | Rename ripples through the fork's `wgpu_wit_encoder_begin_compute_pass` return handle naming and the `[resource-drop]compute-pass` → `[resource-drop]compute-pass-encoder` linker-name change. |
| 6.9 | Error variant "no adapter" surface | Returned as `webgpu-error::not-supported(...)` on `request-adapter` failure | Collapsed into `option::none` — non-availability error path dissolves; adapter-side other failures fall through to whatever error the JS side raises when calling `navigator.gpu.requestAdapter()` (host-defined) | JS satisfier's current `catch { return err(webgpuError('not-supported', ...)) }` on `requestAdapter` returns nothing to encode as error; either return `none` (silent) or let the JS exception bubble up as a component-model trap. The JS satisfier at 15.4 needs to decide — recommend returning `none` on any thrown error to match the browser-wit contract. |
| 6.10 | Ownership of `command-buffer` on submit | `queue.submit(commands: list<command-buffer>)` — comment on fork's extern says "list<own<T>>; ownership transfers" | `device.submit(buffers: list<command-buffer>)` — same ownership contract (browser-wit doc-comment: "consumed") | Behavior parity. No fork change beyond method-name rewrite. |
| 6.11 | Error-arm mapping when propagating JS exceptions | JS satisfier uses `webgpuError('validation', msg)` as the generic catch-all | `gpu-error::validation` still exists; also gains `gpu-error::other(string)` explicitly for uncategorized failures | JS satisfier should route JS-side `TypeError` / non-WebGPU JS errors to `gpu-error::other(msg)` (matches the browser-wit contract). WebGPU-specific `GPUValidationError` / `GPUOutOfMemoryError` / `GPUInternalError` / `device-lost` still map to same-named arms. |
| 6.12 | `adapter.request-device` limits echo | JS satisfier echoes adapter's max limits back to satisfy TVM kernel ceilings | JS satisfier receives `required-limits: option<limits>`. When `none` (recommended fork behavior per 6.2), satisfier restores the max-out pattern; when `some(limits)`, satisfier honors the caller's declared subset only | Preserves M14 behavior verbatim if fork sends `none`; introduces an escape hatch for future callers that want less. |

---

## 7. 15.3 and 15.4 checklists

Distilled from §1-§6. Every bullet is one atomic edit; ordering
within a checklist is dependency-safe (later edits assume earlier
ones landed).

### 7a. Fork C rebridge checklist (target: `~/git/tegmentum/tvm-rt-wasm/src/accelerators/webgpu/`)

Files: `c_api/webgpu_c_api.h` (142 lines, public struct/function
signatures), `c_api/webgpu_js_impl.c` (1179 lines, all WIT bindings +
implementations), `webgpu_common.h` (29 lines), `webgpu_device_api.c`
(184 lines), `webgpu_module.c` (482 lines). Not counted (unaffected):
`c_api/native_impl/webgpu_native_impl.c`, `native_impl/dawn.c`.

**In `c_api/webgpu_js_impl.c`:**

1. Change `WGPU_WIT_MOD` string literal from `"host:webgpu/webgpu@0.1.0"` to `"browser:webgpu/gpu@0.9.0"`. Line 74.
2. Rename the free-function extern from `[method]` prefix set — `wgpu_wit_request_adapter` keeps its `request-adapter` import-name (still a top-level function), but its signature grows one input parameter: an `adapter-options` record (u8 has-power-pref + u32 power-pref-value + u8 force-fallback-adapter, ~8 bytes) — pass `{power-preference: some(high-performance), force-fallback-adapter: false}` for behavioral parity. Return-type also collapses from `result<option<adapter>, error>` to just `option<adapter>` — the ret-area layout at offset 0 becomes `is_some` (u8), offset 4 becomes handle (i32). The current fork parses `wgpu_wit_ret_area[0]` as outer-result-discr and `[4]` as inner-option-discr; drop the outer level.
3. Grow `wgpu_wit_adapter_request_device`'s extern signature: add a `device-descriptor` parameter. Encoding: `(list<string> required_features_ptr+len, u8 required_limits_is_some, [limits record inline])`. Per row 6.2 recommendation, fork always passes `required_features: [], required_limits: none`. Extern parameter grows from `(int32_t adapter_h, uint8_t *ret)` to `(int32_t adapter_h, const uint8_t *desc_ptr, uint8_t *ret)` — pass a pre-built 8-byte `{ptr=NULL, len=0, is_some=0, pad=0}` descriptor.
4. Delete `wgpu_wit_device_queue` (row 1.1). Delete `wgpu_wit_queue_drop`. Delete `WGPU_Device_st.queue_h` field. Delete the corresponding init/free lines in `WGPU_DeviceGet` and `WGPU_DeviceFree`.
5. Rename `wgpu_wit_queue_write_buffer` → `wgpu_wit_device_queue_write_buffer`. Import-name changes from `[method]queue.write-buffer` to `[method]device.queue-write-buffer`. First parameter changes from `queue_h` to `device_h`. Also: return signature loses `result` wrapper — extern's `uint8_t *ret` parameter goes away (fire-and-forget per row 6.6). Callers no longer memset/check ret-area.
6. Rename `wgpu_wit_queue_submit` → `wgpu_wit_device_submit`. Import-name changes from `[method]queue.submit` to `[method]device.submit`. First parameter changes from `queue_h` to `device_h`. Return signature loses `result` wrapper — same as above.
7. Update every call site in `WGPU_MemoryCopyHtoD`, `WGPU_MemoryCopyDtoH`, `WGPU_MemoryCopyDtoD`, `WGPU_FunctionRun` that references `mem->device->queue_h` / `dev->queue_h` / `fn->device->queue_h` to reference `->device_h` and to drop the ret-area checks that followed each write-buffer/submit call.
8. `wgpu_wit_device_create_command_encoder` (row 6.5) — return type loses `result` wrapper. Extern's `uint8_t *ret` goes away; signature becomes `int32_t wgpu_wit_device_create_command_encoder(int32_t device_h)` returning the handle directly. Call sites in `WGPU_MemoryCopyDtoH`, `WGPU_MemoryCopyDtoD`, `WGPU_FunctionRun` shrink.
9. `wgpu_wit_encoder_copy_buffer_to_buffer` (row 6.3) — return type loses `result` wrapper. Same treatment as 8.
10. `wgpu_wit_encoder_finish` (row 6.4) — return type loses `result` wrapper. Signature becomes `int32_t wgpu_wit_encoder_finish(int32_t encoder_h)`. Call sites lose ret-area check.
11. `wgpu_wit_encoder_begin_compute_pass` — return type still `result<compute-pass-encoder, gpu-error>` (spec-side this can validation-fail). Import-name string doesn't change (`[method]command-encoder.begin-compute-pass`), but the returned resource is `compute-pass-encoder` not `compute-pass`. Rename `wgpu_wit_compute_pass_drop` → `wgpu_wit_compute_pass_encoder_drop`; drop-import-name changes from `[resource-drop]compute-pass` to `[resource-drop]compute-pass-encoder` (row 6.8).
12. `wgpu_wit_pass_set_bind_group` — signature grows a `dynamic-offsets: list<u32>` parameter (row 6.7). Extern becomes `(int32_t pass_h, uint32_t index, int32_t group_h, const uint32_t *dyn_off_ptr, uint32_t dyn_off_len)`. Pass `(NULL, 0)` at all call sites.
13. `wgpu_wit_pass_end` — import-name changes from `[method]compute-pass.end` to `[method]compute-pass-encoder.%end` (the `%` is a WIT keyword-escape marker — verify how wit-bindgen-c emits the import-name string; likely still `end`).
14. `struct wgpu_bgl_entry_wire` (row 1.4) — restructure. New shape: `(u32 binding, u32 visibility_flags, u8 ty_discriminator [=0 for buffer], (u8 has_dyn_off, u8 min_binding_size_is_some, u8 pad, u64 min_binding_size, u32 buffer_binding_type_enum))`. Actual byte offsets to be confirmed against wit-bindgen-c 0.60.0 output — the struct layout for variants + inline records is not always obvious. Do a probe run first (build with `--print-canonical-abi` or equivalent) and mirror the emitted layout.
15. `struct wgpu_bg_entry_wire` (row 1.5) — restructure. New shape: `(u32 binding, u8 resource_discriminator [=0 for buffer], pad, (i32 buffer_h, u64 offset, u8 size_is_some, pad, u64 size))`. Same probe caveat as 14.
16. Add new extern for `wgpu_wit_device_create_pipeline_layout` (row 1.3, 4a) with import-name `[method]device.create-pipeline-layout`. Signature: `(int32_t device_h, const int32_t *bgl_handles, uint32_t bgl_len, uint8_t *ret)`. Ret area lowers `result<pipeline-layout, gpu-error>` — 4 bytes discr + 4 bytes handle.
17. Add extern for `[resource-drop]pipeline-layout` — `wgpu_wit_pipeline_layout_drop`.
18. Rewrite `wgpu_wit_device_create_compute_pipeline`'s extern signature (row 1.3): the descriptor changes from `(module, entry, bgl_list, bgl_len)` to `(compute-state, pipeline-layout-option)`. New param shape: `(int32_t device_h, int32_t module_h, const uint8_t *entry_ptr, uint32_t entry_len, u8 layout_kind [1 for explicit], i32 pipeline_layout_h, uint8_t *ret)`. Add a `WGPU_FunctionCreate` sub-step to allocate + retain a `pipeline_layout_h` before this call (call `wgpu_wit_device_create_pipeline_layout` with the single-element bgl list); drop it on `WGPU_FunctionFree`.
19. Rewrite `wgpu_wit_device_create_bind_group_layout`'s extern signature: entries need a `bind-group-layout-descriptor` wrapper — one extra `list<>` framing at the WIT call site. Effective extern shape: `(int32_t device_h, const uint8_t *entries_ptr, uint32_t entries_len, uint8_t *ret)` stays similar; the entries_ptr now points at the new-shape entries per checklist item 14.
20. `wgpu_wit_buffer_get_mapped_range` (row 6.1) — return-type changes from `result<list<u8>, error>` to `result<mapped-range, error>`. Ret area layout: 4-byte discr + 4-byte handle. Add new extern `wgpu_wit_mapped_range_read` with import-name `[method]mapped-range.read`: signature `(int32_t mr_h, uint64_t offset, uint64_t size, uint8_t *ret)`, ret layout `4 bytes discr[currently always ok] + 4-byte ptr + 4-byte len`. Actually browser:webgpu declares `mapped-range.read: func(offset, size) -> list<u8>` (no result) — the extern loses `uint8_t *ret` and returns via a two-out-parameter shape or ret-area-holds-ptr-len. Verify against bindgen output.
21. Add `[resource-drop]mapped-range` extern — `wgpu_wit_mapped_range_drop`.
22. `WGPU_MemoryCopyDtoH` — restructure the readback sequence per row 6.1: after `wgpu_wit_buffer_get_mapped_range`, capture the returned `mapped_range_h`; call `wgpu_wit_mapped_range_read(mapped_range_h, 0, nbytes, ...)`; memcpy the bytes into the caller's `dst`; call `wgpu_wit_mapped_range_drop(mapped_range_h)`; then the existing `wgpu_wit_buffer_unmap`. Net: +2 WIT calls per readback.
23. `flags buffer-usage` bit-position shift (§3 row 2): `WGPU_USAGE_STORAGE` changes from `1<<4` to `1<<7`; `WGPU_USAGE_UNIFORM` changes from `1<<5` to `1<<6`. Update the enum in `webgpu_js_impl.c` and verify against wit-bindgen-c output — the bit values are derived from the flags declaration order, and browser:webgpu inserts `index, vertex` between `copy-dst` and `uniform, storage, indirect, query-resolve`.
24. Error-string routing (`wgpu_wit_forward_error`): the ret-area error variant now decodes as `gpu-error` not `webgpu-error` — the 5-arm variant tags may differ. If bindgen emits variants as `discriminator: u8 + payload` with discriminator = position in declaration, the mapping is `validation=0, out-of-memory=1, internal=2, device-lost=3, other=4` (browser side) vs. `not-supported=0, validation=1, out-of-memory=2, device-lost=3, internal-error=4` (host side). Since fork only reads the message payload and forwards to `TVMAPISetLastError`, this is mostly a validation-that-the-payload-decodes-right change; no arm-specific logic in the fork.

**In `c_api/webgpu_c_api.h`:**

25. `WGPU_DeviceGet(...)` — signature unchanged (opaque struct pointers). No external caller change.
26. `WGPU_FunctionCreate` — signature unchanged.
27. `WGPU_FunctionRun` — signature unchanged.

**In `webgpu_common.h`, `webgpu_device_api.c`, `webgpu_module.c`:**

28. Grep for any `queue`-typed field references in these files. `webgpu_device_api.c` may reference `WGPU_Device_st.queue_h`; if so, remove.
29. No expected changes in `webgpu_module.c` (module.h parsing / WGSL patching lives here — no direct WIT boundary).

**Land as:** 1-2 fork commits on `port/tvm-0.25`. Cognition bumps the
submodule pointer separately (M15.5/15.6 territory).

**Budget:** plan §4 says 90 min; realistic per this checklist is 2-3
hours given the buffer-usage flag re-derivation (item 23), the two
struct re-derivations (items 14+15), and the mapped-range routing
change (items 20+22). Overrun triggers plan §5 fork-rebridge-scope
contingency; three items above (23 flag layout, 14 bgl struct, 15 bg
struct) may need per-item probe runs which multiply time.

### 7b. JS satisfier rewrite checklist (target: `web/src/runtime/webgpu-host-impl.js` — 488 LoC today)

Function-by-function through the current implementation. The class
shape `WebGpuHost` stays; the `hostWebGpuImplsFrom(host)` shape at
the bottom grows to enumerate the wider surface.

1. **File-header comment.** Update the WIT-import comment block from `host:webgpu@0.1.0` to `browser:webgpu@0.8.0`. Add note about the render-side surface being stubbed.
2. **`webgpuError(tag, message)` helper** (lines 54-75). Rename tags per row 1.7: existing `'not-supported'` callers should route to `'other'`; `'internal-error'` → `'internal'`. The helper itself can accept any string tag — the routing is at the call site.
3. **`decodeBufferUsage`** (lines 95-110). Unchanged JS side (`GPUBufferUsage.STORAGE` etc. are browser-owned constants); but the WIT-side flag ordering shifts (§3 row 2) — since this function is decoding a numeric flag mask from the guest to JS constants, the input mask bits change positions. Rewrite the loop to check new bit positions: `storage=1<<7`, `uniform=1<<6`, `index=1<<4`, `vertex=1<<5`, `indirect=1<<8`, `query-resolve=1<<9`.
4. **`decodeMapMode`** (lines 112-122). No change; `map-mode` flags identical.
5. **`decodeBindingKind`** (lines 120-132). Replace: cognition's kind-arm mapping was straight strings. Now decodes a `binding-type` variant discriminator and, if buffer, extracts the `buffer-binding-type` sub-enum. New helper `decodeBindingType(entry)` returning `{ buffer: { type, hasDynamicOffset, minBindingSize } }` for buffer-kind entries and dispatching to sampler/texture/storage-texture stub arms for the others (routes to a `throw webgpuError('validation', 'not routed in cognition')`).
6. **`class WebGpuHost` constructor** (line 135). Add `_GPUShaderStage` field (already present). No change.
7. **`requestAdapter()`** (lines 143-154). Signature grows an `options` decoded argument. Options unpack: `{power-preference, force-fallback-adapter}`. Pass through as `this._gpu.requestAdapter(jsOptions)`. Return-type collapses from `result<option<adapter>>` to plain `option<adapter>` — on success return `{is-some: true, value: adapter}` (or the router-side lowering); on `requestAdapter()` returning null, return `{is-some: false}`; on JS exception, per row 6.9, return `{is-some: false}` (silent) — the exception itself gets logged host-side; treat as "no adapter". Drops the `webgpuError('not-supported', ...)` wrapping.
8. **`requestDevice(adapter)`** (lines 157-193). Signature grows a `descriptor` decoded argument. Current implementation echoes `adapter.limits` back as `requiredLimits` — that stays exactly as-is when the descriptor's `required-limits` decodes to `none` (row 6.12). When `required-limits: some(limits)`, honor the caller's declared subset by translating each `max-*-*` field per §3 row `record limits` to JS `requiredLimits[maxFooBar]`. Field-name mapping: `max-texture-dimension-d1` → `maxTextureDimension1D`, etc. (bare-digit reshaping per WIT rules).
9. **`createBuffer(device, descriptor)`** (lines 196-208). Descriptor shape identical (`size`, `usage`, `mapped-at-creation`); `usage` bit-position shift from §3 row 2 flows through `decodeBufferUsage` (fixed at step 3 above). No other change.
10. **`createShaderModule(device, wgslSource)`** (lines 210-217). No change.
11. **`createComputePipeline(device, descriptor)`** (lines 219-237). Rewrite. New descriptor: `{ compute: { module, entryPoint }, layout: { tag: 'explicit', val: pipelineLayoutHandle } }` (or `{ tag: 'auto' }`). Look up `pipelineLayoutHandle` in the handle table. The current implementation's inline `device.createPipelineLayout({bindGroupLayouts})` step goes away — that's now a caller responsibility (fork calls `create-pipeline-layout` first). Compute pipeline creation becomes: `device.createComputePipeline({ layout: pipelineLayout, compute: { module, entryPoint } })`.
12. **`createBindGroupLayout(device, entries)`** (lines 239-255). Entry shape changes per row 1.4. Rewrite loop: each entry now carries `visibility` (flags) + `ty` (variant). Decode `visibility` bits to `GPUShaderStage.VERTEX | ... | .COMPUTE`. Dispatch on `ty` discriminator: for buffer, produce `{ binding, visibility, buffer: {type, hasDynamicOffset, minBindingSize} }` mapping browser-side `buffer-binding-type` enum arms (`uniform`, `storage`, `read-only-storage`) directly to JS strings. For sampler/texture/storage-texture, stub (throw `gpu-error::validation('not routed')`). The WIT entries are now inside a `bind-group-layout-descriptor` wrapper — router extracts `entries: descriptor.entries` before calling this.
13. **`createBindGroup(device, descriptor)`** (lines 257-275). Entry shape changes per row 1.5. Rewrite loop: each entry's `resource` field is a `binding-resource` variant. For `buffer` arm, unpack `{ buffer: bufferHandle, offset, size }` and construct JS `{ buffer, offset, size }`. For sampler/texture-view, stub.
14. **`createCommandEncoder(device)`** (lines 277-283). Return-type collapses from `result` to plain value (row 6.5). Rewrite to return the raw encoder object; router-side encodes as `own<command-encoder>` not `result<own<>, err>`.
15. **`queue(device)`** (lines 285-289). DELETE. No `device.queue()` method in browser:webgpu. The queue collapse (row 1.1) obviates.
16. **`createPipelineLayout(device, layouts)` — NEW** (row 4a). Signature: takes device + list of bind-group-layout handles. Body: `device.createPipelineLayout({ bindGroupLayouts: layouts })`; return the resulting `GPUPipelineLayout` for the router to mint into the handle table.
17. **`bufferSize`, `bufferMapAsync`, `bufferUnmap`, `bufferDestroy`** (lines 292-322). No change.
18. **`bufferGetMappedRange(buffer, offset, size)`** (lines 306-319). REWRITE per row 6.1. New signature returns a `mapped-range` handle (a wrapper object, e.g. `{ buffer, offset, size, arrayBufferView }`). No copy at this call; store the ArrayBuffer view for later `read` / `write` invocations. Return the wrapper for router-side mint into handle table as `own<mapped-range>`.
19. **`mappedRangeByteSize(mr)` — NEW** (row 4a). Returns `BigInt(mr.arrayBufferView.byteLength)`.
20. **`mappedRangeRead(mr, offset, size)` — NEW** (row 4a). Returns `Uint8Array` copied out of `mr.arrayBufferView` (the current M14 copy behavior moves here, one range at a time).
21. **`mappedRangeWrite(mr, offset, data)` — NEW** (row 4a; not exercised by cognition today but must exist). Copy `data` into `mr.arrayBufferView` at `offset`; return `result<_, gpu-error>`.
22. **`encoderBeginComputePass(encoder)`** (lines 325-331). Returned resource type renamed to `compute-pass-encoder` (row 6.8); JS object is the same. No implementation change; router-side type name only.
23. **`encoderCopyBufferToBuffer`** (lines 333-340). Return-type collapses to unit (row 6.3). Drop the try/catch → err path — throw JS exceptions bubble as component-model trap or get caught router-side and mapped to `gpu-error::other`. Row 6.11 covers routing.
24. **`encoderFinish(encoder)`** (lines 342-348). Return-type collapses to unit (row 6.4). Same as 23.
25. **`passSetPipeline`, `passSetBindGroup`, `passDispatchWorkgroups`, `passEnd`** (lines 351-356). `passSetBindGroup` grows a `dynamicOffsets` list parameter per row 6.7 — pass through to `pass.setBindGroup(index, group, dynamicOffsets)`. Others unchanged. Rename `passEnd` internal binding to reference the new resource name if we ever expose it publicly (naming only).
26. **`queueWriteBuffer` → `deviceQueueWriteBuffer(device, buffer, offset, data)`** (lines 359-372). Migrated to device (row 1.1). Signature swap: first param becomes `device`, not `queue`; body calls `device.queue.writeBuffer(buffer, offset, bytes, ...)`. Return-type collapses to unit (row 6.6).
27. **`queueSubmit` → `deviceSubmit(device, commandBuffers)`** (lines 374-381). Migrated to device. Body calls `device.queue.submit(Array.from(commandBuffers))`. Return-type collapses to unit.
28. **`deviceOnSubmittedWorkDone(device)` — NEW** (row 4b). Body: `await device.queue.onSubmittedWorkDone()`; map JS `'success'`/`'error'`/`'unknown'` → WIT `work-done-status` enum. Stub OK if unused.
29. **`adapterInfo(adapter)` — NEW** (row 4b). Body: `const info = adapter.info ?? await adapter.requestAdapterInfo()`; return `{vendor, architecture, device, description}`. Log-only.
30. **`gpuPreferredCanvasFormat()` — NEW** (row 4b). Return `this._gpu.getPreferredCanvasFormat()` or `'bgra8unorm'` — trivial stub.
31. **Render-side stub methods (row 4c)** — add ~35 methods returning `{ tag: 'err', val: webgpuError('validation', 'not routed in cognition (render-side)') }`. Group under a single `_notRouted(name)` helper for terseness. Enumerate:
    - `createRenderPipeline`, `createRenderBundleEncoder`, `createTexture`, `createSampler`, `getCanvasContext`
    - `encoderBeginRenderPass`, `encoderCopyBufferToTexture`, `encoderCopyTextureToBuffer`
    - `renderPassSetPipeline`, `renderPassDraw`, `renderPassSetBindGroup`, `renderPassSetVertexBuffer`, `renderPassSetIndexBuffer`, `renderPassDrawIndexed`, `renderPassExecuteBundles`, `renderPassEnd`
    - `renderBundleSetPipeline`, `renderBundleSetBindGroup`, `renderBundleSetVertexBuffer`, `renderBundleSetIndexBuffer`, `renderBundleDraw`, `renderBundleDrawIndexed`, `renderBundleFinish`
    - `canvasContextConfigure`, `canvasContextGetCurrentTexture`
    - `textureCreateView`, `textureDestroy`, `textureSize`, `textureFormat`
    - `computePassDispatchWorkgroupsIndirect` (compute-side but unused)
    - `bufferUsage` (unused)
32. **`hostWebGpuImplsFrom(host)` block at bottom** (lines 445-488). Restructure to expose the wider surface. Groupings match browser:webgpu resources: `Gpu`, `Adapter`, `Device`, `Buffer`, `MappedRange` (new), `CommandEncoder`, `ComputePassEncoder` (renamed), `Texture` (stubbed), `TextureView` (empty), `Sampler` (empty), `RenderPipeline` (empty), `PipelineLayout` (empty), `BindGroupLayout` (empty), `BindGroup` (empty), `CommandBuffer` (empty), `CanvasContext` (stubbed), `RenderPassEncoder` (stubbed), `RenderBundle` (empty), `RenderBundleEncoder` (stubbed), `ComputePipeline` (empty). Empty groups still show up so the router can enumerate. `Queue` group is DELETED.

**Test:** `web/test/webgpu-host-impl.test.mjs` must still pass —
buffer roundtrip byte-exact via the new `get-mapped-range → mapped-range.read`
sequence.

**Budget:** ~200-300 LoC growth (488 → ~750-800 LoC). Bulk is the
render stubs (item 31, ~35 one-line stubs) + mapped-range wiring
(items 18-21). Core compute path stays lean.

**Router-side impact (out of scope for 15.4 — this is 15.7):** the
`makeWebGpuRuntimeRouter` slot table grows from 22 to ~60+ entries.
Verify via `extract_iface_func_names` on the composed component per
plan §5 router-slot enumeration warning; the WEBGPU_NUM_FUNCS
constant re-derives.
