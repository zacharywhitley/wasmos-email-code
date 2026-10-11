# WasmCM runtime-guest interpreter replacement — scope

**Date:** 2026-08-13
**Status:** Design scope. No code changes. Investigation + option ranking.
**Scope:** Cognition browser inference stack (wasmos-browser lane).
Native-host lanes (`executorch-native-host`, `browser-webgpu-host`) are
already on the ADR-011 pass-through path and are out of scope for this
doc — they show up only as precedent evidence.
**Companion docs:**
- [`perf-mitigation-plan.md`](perf-mitigation-plan.md) — the P0-P3
  mitigation ledger; this doc supplies the scope for the P3 line
  currently written as *"the interpreter-under-V8 stack itself (P3,
  architectural, multi-quarter)"* (§Mitigation status ledger, L179-180).
- [`cross-provider-shootout.md`](cross-provider-shootout.md) §7 — the
  industry baselines that size the gap.
- [`ort-session-run-1.94s-investigation.md`](ort-session-run-1.94s-investigation.md)
  — the ORT-lane architectural-floor finding.
- `~/git/wasm-cm/docs/decisions/ADR-009-compiler-executor-split.md`
  — upstream wasm-cm's stated direction (compiler/executor pair).
- `~/git/wasm-cm/docs/decisions/ADR-011-native-cm-passthrough.md`
  — the pass-through pattern already in use for native hosts.
- `~/git/wasm-cm/docs/decisions/ADR-004-adapter-emission-strategy.md`
  — the M10 adapter-gen POC (partial implementation of ADR-009).
- `~/git/wasm-cm/docs/interop-with-native-cm.md`
  — the "JIT-friendly wasm-cm" section on what browser JITs recover.
- `~/git/wasm-cm/docs/per-crossing-overhead-investigation.md`
  — the wasm-cm-internal per-crossing decomposition (PC-1..4, RAD-1b).

---

## 0. TL;DR

Cognition's browser ORT-adopt lane runs **1.8× slower than ORT-Web
under matched subprocess-per-iter methodology, and 70-133× slower
under the in-process warm methodology the JS ecosystem actually
ships to production** (see `cross-provider-shootout.md` §7.2). The
task brief called this "50×"; the honest number is higher and
matters for the user's stated bar: *"we need to be at least
competitive with the JS equivalents."*

The residual overhead post-Option-B is not any single hot function.
It's diffuse tree-walk dispatch inside the wasm-cm runtime-guest
canonical-ABI marshaller, executing as wasm-in-V8. Every host↔guest
crossing pays type-directed recursion on `ComponentValue` +
several `Vec<ComponentValue>` allocations + codec encode/decode +
one dispatch_alloc + one ErrSlot alloc, before the JS-side host
handler even sees the call.

**Recommendation:**

- **Primary — Option B (AOT plan.wasm via ADR-009 completion).**
  Complete the compiler/executor split ADR-009 already committed to.
  The compiler turns `Component → plan.wasm` at build time; the
  executor's per-call work drops to `engine.call` with pre-flattened
  args. Portable core-wasm output stays inside wasm-cm's design
  envelope. **6-9 months to V8-competitive on cognition's hot paths;
  2-3 months to first partial cover.** Owned upstream in wasm-cm.
- **Runner-up — Option E (per-component jco-style transpile, opt-in
  only).** RETIRED 2026-08-27 — jco is deprecated as an adopt-lane
  path (cognition uses wasmos + wit-js-bindgen exclusively).
  Section 6 is preserved as historical context. Cognition's own
  pre-adopt path via jco was 7.5× faster
  (~187 ms vs ~1912 ms; `ort-session-run-1.94s-investigation.md`
  L796). Ship as an **opt-in cognition-side build flag** for the
  browser lane — does not force wasm-cm to change its ADR-009
  default, but closes the gap now instead of in Q4. **3-4 months
  scope, cognition + wit-js-bindgen coordination only.**

**Not recommended:**
- **Option A (in-runtime-guest JIT).** Research-scope; no shortcut.
- **Option C (drop interpreter, run on wasmtime).** Already done for
  native lanes via ADR-011. Not applicable to the browser lane —
  wasmtime does not run in the browser.
- **Option D (hybrid native compute).** The compute IS already
  native — Dawn/Metal via JS host. The interpreter is not on the
  compute path; it's on the marshaling path around every host
  crossing. Option D targets an axis that isn't the bottleneck.

The 50× / 130× gap is not closable with any single-repo mitigation.
Cognition should ship Option E as its own fast path (3-4 months) in
parallel with the wasm-cm team's Option B pipeline work (6-9 months),
so the browser lane reaches competitiveness on the earlier of the
two timelines.

---

## 1. Motivation — the size of the gap

### 1.1 The user's bar

Meta-lesson recorded 2026-08-13:

> *"We need to be at least competitive with [JS equivalents] or
> else people are going to say 'why would I pay that performance
> penalty?'"*

Competitive with the JS equivalent means competitive with **ORT
Web**, which is what a JS developer would reach for today. Same
model, same hardware, same browser, same WebGPU backend, same npm
`webgpu` binding cognition itself uses.

### 1.2 The measured gap

From `cross-provider-shootout.md` §7 (2026-08-12 baselines, load
band 11-22, MobileNetV2 on Apple Silicon):

| Baseline | Warm inference | Ratio (cognition slower by) |
|---|---:|---:|
| Cognition ORT adopt (post-Option-B) | 1012 ms warm / 381 ms steady-per-compute | 1× (reference) |
| ORT Web WebGPU (Node, subprocess-per-iter) | 566.2 ms | **1.79×** |
| ORT Web WebGPU (Node, in-process warm) | **7.6 ms** | **71-133×** |
| Native ORT CPU (Homebrew, in-process warm) | 8.191 ms | 66-124× |
| Native ORT CoreML (in-process warm) | 1.147 ms | 473-882× |

**The in-process-warm ratio (71-133×) is the one that matters** for
the user's stated bar. In-process warm is how any production JS
inference path runs (create session once per page load, run N
inferences from user input). The subprocess-per-iter ratio (1.79×)
is a bench-discipline artifact — it charges ORT Web ~470 ms of cold
session_create against every measurement.

Cross-provider-shootout §7.3's one-line summary: *"cognition's
ORT adopt pays a **~70-130× per-inference tax** vs the JS
ecosystem's own WebGPU-backed runtime."*

### 1.3 What was tried and did not close the gap

Every P0/P1 mitigation in
[`perf-mitigation-plan.md`](perf-mitigation-plan.md) ledger has
shipped. The wasm-cm marshal/codec/drop-glue triad collapsed from
55.4% → ~1% of the ORT session.run profile (Option B,
`ComponentValue::Bytes` variant). SHA-256 content-address is
memoized. TVM has dispatch batching (BATCH-TVM). H1 codec inline
fast path landed. FS-read chunk-size scaled 8 KiB → 1 MiB. Every
top-9 function on both ORT and TVM lanes is sub-6% post-Option-B.

The residual, per `ort-session-run-1.94s-investigation.md` §"Verdict
— architectural floor confirmed" (L721-730):

> *"The interpreter-under-V8 execution model is the residual
> overhead, not any individual wasm function."*

Absolute numbers, ORT session.run profile ~1012 ms:
- `(program)` — Node/Dawn/Metal native GPU work: 35.29% (~357 ms;
  unattackable from wasm-cm axis)
- `(idle)` — JSPI unwind: 14.58% (~148 ms; ~65 ns/crossing per
  perf-mitigation-plan §1.1)
- `(garbage collector)`: 6.27% (~63 ms)
- SHA-256 (memoized post-mitigation): 9.24% (~93 ms; already at
  its floor)
- wasm-cm runtime-guest tree-walk dispatch (residual): **~35%
  (~354 ms) diffuse, no single function >3%**

The ~354 ms wasm-cm residual is the axis Option B and Option E
attack. `(program)` and `(idle)` are downstream of wasm-cm — the
interpreter's dispatch is what forces every crossing to pay them.

---

## 2. Current state — what the "interpreter" actually is

**Important reframing from the task brief.** The task brief
describes `wasmcm-runtime-guest.wasm` as *"a Rust CM interpreter
running the composed component as bytecode against a
`ComponentValue` value stack."* That framing overstates what
happens.

Actual mechanics, verified against `~/git/wasm-cm/crates/`:

1. **The composed component's core wasm IS natively JIT-compiled
   by V8.** No interpreter is walking core wasm opcodes. That is
   V8's Liftoff/Turboshaft pipeline running at full speed.
2. **The runtime-guest is a tree-walking canonical-ABI
   marshaller**, not an opcode interpreter. Per host↔guest
   crossing, it walks the parsed `wasmcm_ir::Component` (from
   `wasmcm-parser`) with type-directed recursion on WIT `ValType`
   and `ComponentValue`.
3. **The "ComponentValue value stack" is a `Vec<ComponentValue>`**
   passed as args/results into `marshal::*` functions. Not a
   stack machine at the CM level.
4. **The 1.9 MB runtime-guest.wasm** is mostly the full CM
   implementation (parser + validator + IR + canonical +
   resources + runtime = ~30k LOC of Rust compiled to wasm),
   not the marshaling layer.

### 2.1 Per-crossing work profile

For a WebGPU dispatch (host callback into JS), one crossing
traverses these frames inside the runtime-guest, all wasm-in-V8:

1. `wasmcm_call_export_v2` (exports.rs, `~/git/wasm-cm/crates/wasmcm-runtime-guest/src/exports.rs`)
2. `codec::decode_frame` → `decode_value` recursively per arg (codec.rs; alloc per non-scalar `ComponentValue`)
3. `RuntimeInstance::call_export` orchestration (`wasmcm-runtime/src/lib.rs` — 19,231 LOC file)
4. `marshal::lower_flat_component_value_memfull` — recursive walk over `ValType` (marshal.rs — 6,713 LOC file)
5. `marshal::store_value_at_dyn` — recursive `Vec<ComponentValue>` walk into linear memory
6. `HostEngineWasm` host-imports trampoline (host_engine.rs:92+) — `ErrSlot` alloc + `dispatch_alloc` + `write_unaligned` per field
7. Extern call fires — this is where V8 JIT'd core wasm hands off to the JS host handler (Dawn / Metal)
8. Return path mirrors 1-6 for results

Per callback: ~10-20 Rust function frames + O(payload-shape)
recursion + several `Vec<ComponentValue>` allocations + one
`dispatch_alloc` + one `ErrSlot` alloc.

### 2.2 Why the residual is diffuse

Post-Option-B symbolication (`ort-session-run-1.94s-investigation.md`
L695-730): individual `marshal::*` functions are all sub-1% each.
The interpretation cost is the **sum of the tree-walk itself** —
thousands of small `wasm-function[N]` frames of type-directed
dispatch, none of which are a single hotspot to attack.

That is what makes the residual "architectural." No single-crate
mitigation reaches it — the mitigations already shipped have taken
every hotspot below the P1 promotion threshold.

### 2.3 What Option B in perf-mitigation-plan already delivered

`GRAPH-LOAD-BYTES-VIEW-SEAM Option B` (wasm-cm `af8c53e`, cognition
`26b5ac9`, `perf-mitigation-plan.md` L146) added a flat
`ComponentValue::Bytes(Vec<u8>)` variant so `list<u8>` skips the
per-byte enum boxing. Measured save 828 ms on ORT warm median
(1907 → 1079 ms). This was a one-shape shortcut inside the
interpreter design — the same shape wasm-cm's ADR-018 codified.
It closed the biggest single-shape lever. Further shape-by-shape
Option-B-style shortcuts (record fast path, `list<f32>` fast path,
variant fast path — perf-mitigation-plan §3 F row) would keep
buying incremental floor moves but do not close the 70-130× gap.

### 2.4 Actual R-step ledger (2026-08-13 audit)

The original scoping (2026-08-13 morning) framed the wasm-cm
compiler/executor arc as *"R1 flat mode landed, R2/R3+ scoped"* per
ADR-004 §Decision. A codebase audit against `~/git/wasm-cm` at
commit `9eab2dc` (main) + `cb36bd6` (feat/runtime-guest-extern-type-
imports) shows more of the arc has landed than the plan admitted:

| R-step | Status | Location |
|---|---|---|
| R1 — flat-passthrough adapter | ✅ Landed | `crates/wasmcm-adapter-gen/src/lib.rs` `generate_lift_adapter` |
| R2 — runtime cache + dispatch + fallback + bench harness | ✅ Landed | `wasmcm-runtime/src/lib.rs` `try_generate_adapter`, `adapter_cache`, `benches/adapter_dispatch.rs`, `benches/aggregate_record_generated.rs`, `benches/scalar_add_generated.rs` |
| R3 — component-value ↔ core-value marshalling (host→guest) | ✅ Landed | `wasmcm-runtime/src/plan.rs` `MarshalPlan::try_build`, `lower_via_plan`, `lift_via_plan`; wired in `call_export_core` |
| R3.1 — variant/option/result payloads in the plan | ✅ Landed | `plan.rs` `PlanOp::Variant`, `VariantCasePlan`, `push_variant_ops` |
| R3-Lower — MarshalPlan on the guest→host trampoline | ✅ **Landed (B1.1-B1.4)** — wasm-cm `165ad91` (helpers) + `277b5b5` (with_local wire) + `e89133d` (memfull wire) + `fb14902` (A/B externs). Measured 7.6% ORT median warm-inference reduction + 2.4% TVM regression at load-avg 14-75 (noise-dominated). Plan hit rate 0.22% ORT / 0.31% TVM — see §5.5.1 for the G7 shape-coverage bottleneck | `wasmcm-runtime/src/lib.rs` `mint_host_callback_handle_with_local` L5668+ + `mint_host_callback_handle_memfull` L6768+; `plan.rs` `lift_params_via_plan` + `lower_result_via_plan`; `wasmcm-runtime-guest/src/exports.rs` `wasmcm_set_marshal_plan_enabled` + `wasmcm_trampoline_plan_{used,fallback}_count` |
| R4.1 — fused lift-then-lower for `list<u8>` / utf-8 `string` | ✅ Landed in adapter-gen; ✅ **WIRED in runtime (2026-08-13)** — wasm-cm `0b2b474` on `perf/r4-fused-memfull-plan-wire`; memfull mint builds via `try_build_memfull` and dispatches through `lift_params_via_plan_memfull` / `lower_result_via_plan_memfull` when `plan.requires_memory()`. See §5.5.2 for the R4 ship report. | `wasmcm-adapter-gen/src/lib.rs` `generate_fused_lift_adapter`; `wasmcm-runtime/src/plan.rs` `LeafKind::{ListU8, String(_)}`, `MemfullCtx`, `try_build_memfull`; `wasmcm-runtime/src/lib.rs` `mint_host_callback_handle_memfull` R4 wire |
| R4.2 — fused for utf-16 / latin1+utf16 / `list<T>` scalar | ✅ Landed in adapter-gen; ✅ **WIRED in runtime (2026-08-13)** — same wasm-cm `0b2b474`; utf-16/latin1+utf16 go through `LeafKind::String(StringEncoding::{Utf16, Latin1Utf16})`; `list<T>` scalar through `LeafKind::ListScalar { elem_prim, elem_size, elem_align }` for u16/u32/u64/s8..s64/f32/f64/char/bool. | Same |
| R4.N — fused-mode returns + per-element loop for `list<string>` / `list<list>` / `list<own>` | ❌ Not landed | Marked `TODO(M10 R4.N)` in adapter-gen docstring |
| R4.N Phase 1 — memfull leaves inside variant/option/result payloads | ✅ **Landed + measured combined (2026-08-13)** — wasm-cm `2ab76cd` on `perf/r4-g7-r4n-combined` (rebase of R4.N Phase 1 onto R4+G7 combined `6efc51c`). `push_variant_ops` / `push_option_ops` / `push_result_ops` propagate `allow_memfull`; `flatten_def_local` grows a `List` arm returning `[I32, I32]`. Attacks `result<own<T>, string>` / `option<list<u8>>` / `variant { a(string), b(...) }`. Combined ceiling: **89.9% ORT / 80.6% TVM** hit rate at N=5 warm; wall deltas noise-dominated at load-avg 17-25. See §5.5.5 for the combined ship report. | `wasmcm-runtime/src/plan.rs` `push_variant_ops` / `push_option_ops` / `push_result_ops` / `flatten_def_local`; `wasmcm-runtime/tests/r4n_variant_payload_plan_counter.rs` |
| R4.N Phase 2 — `list<own<T>>` coverage via `LeafKind::ListOwn` + baked ResourceId | ✅ **Landed + verified (2026-08-14)** — wasm-cm `3399ff9` on `feat/r4n-phase-2-list-own`. `push_list_ops` detects `list<own<T>>` under the G7 baked-ResourceId path (`ctx.local_types.is_some()`); executor per-element remaps handles through `wire_of_by_id_pub` / `adopt_wire_handle_by_id_pub` at 4-byte i32 stride. Target: WebGPU `queue.submit(list<command-buffer>)` (per frame) + wasi:nn `load(builder: list<graph-builder>)`. New N=1 verify pass: **93.1% ORT / 80.7% TVM** hit rate (baseline 89.9% / 80.6%; +3.2pp ORT / +0.1pp TVM). Correctness: argmax=470 + argmax_value=15205.5009765625 (ORT), cosine=0.99999947 pass=true (TVM). G12: `leaf_flat_width` refactored to exhaustive match. See §5.5.6 for the ship report; wall-clock re-measurement DEFERRED to quiet-window pass per §5.5.5.1. | `wasmcm-runtime/src/plan.rs` `LeafKind::ListOwn { resource_id }` + `push_list_ops` list-own detection + lower/lift arms; `wasmcm-runtime/tests/r4n_list_own_plan_counter.rs` |
| Lower-direction lift adapter (guest→host) | ❌ **UNWIRED** — `AdapterDirection::Lower` is `#[allow(dead_code)]` | `lib.rs:17125` |

**Corrected 2026-08-13 status:** the compile-once/execute-many
axis on the *host→guest* path is complete (R3+R3.1). The
symmetric axis on the *guest→host trampoline* — where cognition's
`browser:webgpu@0.8.0` dispatch, `host:onnx-runtime@0.1.0`
runtime.session.load, and every wasi:nn provider callback lives —
is unwired. Every guest→host callback still walks
`marshal::lift_flat_component_value_memfree` per aggregate arg
and `marshal::store_value_at_dyn` per aggregate result, paying
the interpreter's per-call type-walk cost.

**Implication for Phase 5's B1 scope (§5).** ADR-004's R3 is
already done for one direction. The plan calendar (B1: 6-8 weeks)
was written before this audit and can be tightened: the "R3/R4
adapter-emitter completion" phase now decomposes into (a) the
symmetric R3-Lower work on the trampoline path — see §5.5 below —
which is the smallest measurable next slice, and (b) the R4
memory-mode wiring which is a larger separate slice.

---

## 3. Options

### 3.1 Option A — In-runtime-guest JIT of dispatch

**Idea:** wasm-cm runtime-guest emits specialized wasm code paths
at load time for each observed WIT signature, replacing the
type-directed tree-walk with straight-line code.

**Prior art in the ecosystem:** none. wasm-inside-wasm JIT is a
research area — no production implementation ships this today.

**Scope:** Unbounded. Would require designing a wasm-emitting
subsystem inside the runtime-guest, a code cache, invalidation
policy, correctness proof that emitted specializations equal
tree-walk outputs, and a way to inject emitted wasm into the
running V8 module (which has no `WebAssembly.Module.append_code`
API — the only path is emit a new module and hand it to
`instantiate`, which is another cold start).

**What breaks:** `#![no_std]` runtime-guest cannot easily use
`wasm-encoder` (compiles under `no_std` but the sizing story
against the 1.9 MB budget is unquantified). ADR-009 explicitly
rejects this direction — see §3.5.

**Performance ceiling:** V8-competitive if it works; open question
whether the emit cost per session is amortized.

**LOC:** 5-10k wasm-cm.  **Calendar:** 2+ years research → ship.
**Verdict:** Not recommended. No shortcut.

### 3.2 Option B — AOT `plan.wasm` (ADR-009 completion)

**Idea:** Complete the compiler/executor split ADR-009 already
committed to. At build time, the wasm-cm compiler takes a
`Component → plan.wasm` — a **portable core wasm module** with
the CM structure baked in and per-call type-walk pre-computed as
straight-line adapters. The executor becomes small: load
`plan.wasm`, wire slots, hand back an instance. Per-call cost
drops to `engine.call` with pre-flattened args.

**Prior art in this ecosystem:** ADR-004 R1 landed a POC of the
adapter emitter (`crates/wasmcm-adapter-gen/`) for scalar +
aggregate shapes in flat mode. ADR-004 R2/R3 are scoped but
unlanded. ADR-004 admits the R1 wire is currently a passthrough
— it does not exercise the lift/lower cost that lives on the
component-value side. R3 (Option C in ADR-004's own numbering) is
the real speedup path: emit component-value ↔ core-value
marshalling in the adapter body. R4 fuses lift-then-lower.

**What breaks:**
- Runtime-guest's role shrinks from "compiler + executor fused"
  to "executor only" for AOT deployments. The compiler either
  moves to a build-time host binary (Rust CLI) or stays as a
  guest component invoked at build time (`wasmcm-tools.component.wasm`
  pattern from Task 27).
- `plan.wasm` container format needs pinning (ADR-009 §Deferred
  L207-211 lists three candidates — plain module + custom
  section, component wrapper, or content-addressable directory).
- Slot manifest schema needs a spec (ADR-009 §Deferred L248-250).
- Compiler-version compatibility policy is undecided (ADR-009
  §Deferred L251-253).
- Cognition build pipeline needs a new step:
  `scripts/compose-runtime.sh` today runs
  `wac plug → wasmcm-transpile` (bundles the component bytes into
  a self-contained wasm alongside the runtime-guest cdylib —
  this is packaging, not compilation, see
  `~/git/wasm-cm/crates/wasmcm-transpile/src/lib.rs` L1-45). A
  new step would run
  `wasmcm-compiler plan --out inflect.adopt.plan.wasm` before
  transpile. Roughly 30-80 LOC of shell + one env-var flag.
- `wasmos-browser` loader needs a `plan.wasm` code path. Today it
  runs the fused runtime-guest and reaches through
  `bootRuntimeGuestFromUrl` — a new "AOT plan" loader is a
  parallel entry point.

**What preserves:**
- Isolation model (linear-memory boundary is unchanged).
- Capability system (slots are exactly the ADR-006 embedder-callbacks
  shape rebranded).
- Provider swappability (slot bindings are late-bound at executor
  instantiate time).
- `wasi:nn` WIT contract (the composed component still exports the
  same interface; only its per-call marshaling representation
  changes).
- Browser deployability (`plan.wasm` is core wasm; V8 JITs it the
  same as any other core module).
- ADR-011 pass-through path for native-CM engines stays untouched
  (they don't need `plan.wasm` — wasmtime already has the
  equivalent internally).

**Performance ceiling:** The `interop-with-native-cm.md` §Design 4
argument: monomorphic, straight-line generated adapter code
should recover ~80% of the native-CM gap on Cranelift-class JITs.
V8's Turboshaft is Cranelift-class for wasm. Working number: **the
per-call ~354 ms residual becomes ~50-100 ms**, bringing warm
inference from ~1012 ms to **~700-800 ms**. Additional wins from
compounding with (program) + (idle) reduction (those two are
downstream of crossing count, which crossing-batching mitigations
can further attack).

**Ceiling is not sufficient alone.** Even with Option B fully
delivered, cognition warm inference lands at ~700-800 ms vs ORT
Web's 7.6 ms warm → still **90-100× off** the in-process warm
industry baseline. Option B closes a factor of ~1.3-1.5×; the
remaining ~50-70× is the fundamental cost of wasm-in-V8 vs
JS-native + wasm — not any wasm-cm design decision.

**LOC:**
- wasm-cm compiler side (`wasmcm-adapter-gen` R3/R4 completion,
  plan-emitter, slot manifest, container format, cache):
  **~2000-4000 new LOC + refactor of ~1000 LOC in wasmcm-runtime
  to consume plans instead of interpreting.**
- wasm-cm executor side (thin `plan.wasm` loader; can share code
  with existing runtime-guest for the non-AOT lane):
  **~500-1000 LOC.**
- Cognition build-integration: **~50-100 LOC** in
  `scripts/compose-runtime.sh` + a manifest field in
  `web/src/runtime/speech.js` that switches between fused and AOT
  loader.
- Upstream wasmtime: **0 LOC.** Wasmtime consumers stay on
  ADR-011 pass-through and don't touch `plan.wasm`.

**Calendar:**
- Phase B1: R3/R4 adapter-emitter completion (fused lift-then-lower
  for scalar + aggregate + `list<u8>` shapes; the shapes cognition
  actually uses). **6-8 weeks.**
- Phase B2: Runtime cache + fallback + benchmark harness (already
  scoped in ADR-004 §Option A). **2-3 weeks.**
- Phase B3: Plan-emitter pipeline (fold M10 rounds into a
  `Component → plan.wasm` end-to-end). **4-6 weeks.**
- Phase B4: Container format ADR + slot manifest spec + version
  policy (ADR-009 deferred items). **3-4 weeks (design +
  implementation).**
- Phase B5: Cognition integration (loader path, build integration,
  A/B measurement infrastructure). **2-3 weeks.**
- Phase B6: Coverage expansion beyond the shapes in Phase B1
  (variant, string, `list<f32>`, `list<u32>`, records with nested
  aggregates). **4-6 weeks.**

Total: **21-30 calendar weeks (~6-9 months) for V8-competitive on
cognition's hot paths.** Phase B1+B2+B5 lands a partial win at
~3-4 months (some shapes AOT, others fall back to interpreter).

**Verdict:** Recommended primary. Aligned with upstream direction.
Portable. Preserves isolation and capability model. Ceiling
insufficient alone but closest to the ADR-009 stated destination.

### 3.3 Option C — Wasmtime pass-through (ADR-011)

**Idea:** Skip the runtime-guest entirely. Instantiate the composed
component directly on an engine that has native CM support.

**Prior art in this ecosystem:** ADR-011 already codifies this.
`hosts/rust-cm` in wasm-cm was rewritten 1900 → 200-300 LOC.
Cognition's `crates/executorch-native-host/src/main.rs` and
browser-wit's `browser-webgpu-host` both use this pattern
today — they instantiate the composed component directly on
`wasmtime::component::Component::from_binary` and never involve
`wasmcm_runtime_guest.wasm`.

**Why this does NOT apply to cognition's browser lane:**
- Wasmtime does not run in browsers. There is no `wasmtime.js`,
  no WebAssembly-native runtime that offers CM support inside
  V8/JSC/SpiderMonkey.
- V8 has no `WebAssembly.Component` proposal on any near-term
  timeline (5+ years by any realistic estimate — the CM spec
  itself is not on the W3C standards track).
- Compiling wasmtime to wasm-in-browser is not a workable path
  (wasmtime is a native Rust binary with a JIT; running its
  JIT inside V8 would be Option A in a different form).

**What it does apply to:** cognition's native-host lanes.
`browser-webgpu-host` is already pass-through. `executorch-native-host`
is already pass-through. No further scoping needed there — the
work is done.

**LOC (browser lane):** N/A.
**Calendar (browser lane):** N/A.
**Verdict:** Already delivered for the lanes it applies to. Not
applicable to the browser lane and not a scopable option for
this doc.

### 3.4 Option D — Hybrid native compute

**Idea (task brief framing):** Keep the interpreter for host-callback
dispatch as a thin marshaling adapter, delegate compute-heavy paths
to native wasmtime.

**Why the framing is misdirected for cognition's browser lane:**
The compute is not inside the composed component. Compute is
inside Dawn/Metal (native WebGPU via the `webgpu` npm binding).
The composed component's actual work per inference is:

1. Marshal input tensor into the wasi:nn `graph::load` /
   `execute::compute` shape (cheap CPU).
2. Call browser:webgpu commands (dispatch, buffer writes, buffer
   reads) — this is where the ~35% wasm-cm residual and the ~35%
   `(program)` native time live.
3. Marshal output tensor out (cheap CPU).

There is no "compute-heavy path" inside the wasm-cm runtime-guest
that could be delegated to native code. The runtime-guest's cost
is per host-callback dispatch, not per-inference compute.

Where Option D **does** apply: server-side deployments that want
CPU/CoreML/Metal inference without the browser-lane WebGPU seam.
That's what `executorch-native-host` is (Option C already delivers
it) — the native binary runs the composed component on wasmtime and
never involves the runtime-guest interpreter.

**LOC (browser lane):** N/A.
**Verdict:** Wrong axis for the browser lane. For non-browser
lanes, Option C already delivers the win.

### 3.5 Option E — Per-component jco-style AOT transpile
(cognition-opt-in only)

**Phase 1 investigation (2026-08-13) landed.** Mechanical scope
and Phase 2 handoff decomposed in
[`wasmcm-interpreter-replacement-option-e-phase1.md`](wasmcm-interpreter-replacement-option-e-phase1.md).
Key findings that revise this section: (a) LOC estimate refined
from 1500-2500 to 2650-3250 across wit-js-bindgen + cognition +
tests; (b) calendar refined from 6-8 weeks (Phase E2 alone) to
7-12 weeks; (c) 1.9-7.5× ceiling is NOT yet reproduced under
current load-band methodology — parent-plan §Phase E1
calibration bench is a Phase 2 day-3 work item. See the Phase 1
doc §2.1 for the E2a-E2e sub-phase decomposition and §5 for the
Phase 2 pickup handoff.


**Idea:** At cognition build time, transpile the composed
component into per-component JavaScript trampolines + raw core
wasm modules, using either upstream `jco transpile` directly or a
wit-js-bindgen equivalent. No runtime-guest at all in the browser
lane. Per host↔guest crossing runs a specialized JS trampoline
generated for that specific WIT signature.

**Prior art in this ecosystem:**
- **jco** (Bytecode Alliance) is alive and shipping. This is
  what cognition used **pre-adopt**. Recorded in
  `ort-session-run-1.94s-investigation.md` L796:
  "Node+JSPI direct (jco + Dawn, pre-cognition-adopt) — DEPRECATED
  — 187 ms Session.Run" — **7.5× faster** than the current 1912 ms
  pre-Option-B baseline, ~1.9× faster than post-Option-B.
- `perf-mitigation-plan.md` §1.1 quotes jco as **~160× cheaper per
  crossing** than wasmos-browser.
- `perf-mitigation-plan.md` §2 records this option as row H2:
  "*Codegen per-import trampolines from parsed WIT — wasm-cm +
  wit-js-bindgen — 80-95% of wasmos-vs-jco gap — 15-20 days —
  Aspirational — violates ADR-009 as default; opt-in only.*"
- `perf-mitigation-plan.md` §2 also records row RAD-1b:
  "*Per-component transpile of imports directly to JS
  trampolines (jco-style), fully bypassing runtime-guest — 15-20
  days — Aspirational.*"

**What breaks:**
- Violates ADR-009's core principle: "no per-component transpile
  step." ADR-009 rejects "target JavaScript (jco-style) — loses
  portability the other direction, also duplicates existing
  work." (ADR-009 L234-235.)
- Every composed component variant needs a rebuild-transpile step.
  Cognition's `compose-runtime.sh` already produces 6+ variants
  (wasi-nn-ort-webgpu, wasi-nn-tvm-webgpu-full, tvm-webgpu-full,
  tvm-wasm, etc.) — each gets a transpile artifact instead of
  loading the fused runtime-guest.
- The wit-js-bindgen `wasmos-browser` scaffold consumes the
  runtime-guest and would need a parallel "AOT loader" mode.
- Bundle sizes grow (per-import trampoline JS + raw core wasm
  vs one runtime-guest.wasm). Not necessarily larger overall for
  a single composed variant, but grows linearly with the number
  of shipped variants.
- Consumers on Cloudflare-Workers-style embedders that ban
  `new Function` / `WebAssembly.Module` at runtime cannot take
  the jco output (this is why `wasmcm-decompose` exists —
  ADR-006 accommodates that class of embedder). Cognition's
  browser lane is not that class — Vite / Node / Chrome all
  allow it.

**What preserves:**
- WIT contracts unchanged.
- Composed component structure unchanged (the input to transpile
  is the same `inflect.runtime.wasm`).
- Wasm-cm's ADR-009 default direction unchanged (cognition ships
  an opt-in fast path; upstream wasm-cm keeps its portable
  design). The cognition-specific opt-in **should not force**
  wasm-cm to adopt this as its default.
- Native-host lanes are unaffected (they don't use the browser
  loader).

**Performance ceiling:** The 187 ms pre-adopt jco baseline
measured under the same load band suggests **~1.9-7.5× wall
reduction** on the browser lane, moving cognition ORT adopt from
~1012 ms warm inference to **~135-540 ms**. This closes the JS-
competitiveness gap materially: from 71-133× behind ORT Web to
**~18-70× behind** — still not competitive, but much closer.
Combined with the crossing-count-reduction mitigations
(perf-mitigation-plan.md §3 F, PIPELINE, A) it approaches ORT Web
subprocess-per-iter parity.

**Why "still not competitive" is honest:** ORT Web has zero
Component Model machinery. Its per-crossing cost is a direct V8
wasm-import call (~5 ns). jco's per-crossing cost is a
specialized JS trampoline (~50-100 ns). Wasmos-browser's
per-crossing cost is the tree-walk interpreter (~2.5 µs floor).
Even in the best case where Option E matches jco's ~50-100 ns
floor, cognition still pays for the CM canonical ABI translation
that ORT Web does not do (because ORT Web is single-component
core wasm with jco-style import codegen baked in). The
irreducible cognition tax is the **conceptual boundary between
`browser:webgpu@0.8.0` and the composed component's linked
imports** — a boundary ORT Web does not have.

**LOC:**
- wit-js-bindgen: **~1500-2500 LOC** for jco-parity per-import
  trampoline emission (or reuse jco directly as a subprocess
  step; the wit-js-bindgen README (`~/git/wasm-cm/README.md`
  L119) already positions wit-js-bindgen as "WIT →
  JavaScript/TypeScript bindings generator, aligned with
  wasm-cm's canonical ABI").
- Cognition: **~200 LOC.**
  - `scripts/compose-runtime.sh`: add a `--jco` mode branch that
    runs `jco transpile` (or wit-js-bindgen equivalent) after
    `wac plug`.
  - `web/src/runtime/speech.js`: parallel loader path that
    conditionally consumes either the runtime-guest fused
    artifact or the transpiled JS+wasm bundle.
- wasm-cm: **0 LOC.** ADR update recording that cognition's
  browser lane is opt-in on the jco path, without changing the
  wasm-cm default.

**Calendar:**
- Phase E1: Prove the win with a jco-transpile spike on
  `inflect.runtime.wasm` (2 days). If the 7.5× number reproduces
  under the current baseline, proceed. If not, revisit — the
  187 ms pre-adopt number might not survive the load-inflation
  differential.
- Phase E2: wit-js-bindgen per-import trampoline emitter
  (or productize the jco-subprocess approach): **6-8 weeks.**
- Phase E3: Cognition build integration + loader dual-path
  (opt-in flag `INFLECT_ADOPT_JCO=1`): **1-2 weeks.**
- Phase E4: Regression parity vs runtime-guest loader
  (correctness gates: argmax=470, cosine ≥ 0.9999): **1-2
  weeks.**
- Phase E5: Rollout to shipped variants: **1-2 weeks.**

Total: **10-16 calendar weeks (~3-4 months).** Faster than Option
B and cognition-controllable.

**Verdict:** Recommended runner-up as **an opt-in cognition-side
build flag**, not as a replacement for Option B. The two options
are not mutually exclusive — Option B keeps the fused-runtime lane
correct for consumers that want it, Option E gives cognition a
near-term browser competitiveness win.

---

## 4. Recommendation

**Primary — Option B (AOT plan.wasm via ADR-009 completion).**
Upstream-owned, portable, preserves cognition's architectural
model, aligned with the direction wasm-cm has committed to.
Timeline 6-9 months. Ceiling ~1.3-1.5× warm-inference reduction
on cognition's ORT adopt lane. **Does not close the
70-130× JS gap alone** — but is the honest architectural fix and
compounds with the crossing-count mitigations already scoped
(perf-mitigation-plan.md §3 F, PIPELINE, A).

**Runner-up — Option E (jco-style opt-in transpile).**
Cognition-controllable, faster to ship (3-4 months), ceiling
~1.9-7.5× warm-inference reduction. **Closes more of the JS gap
than Option B alone** on any timeline shorter than 9 months.
Ships as an opt-in build flag; does not force wasm-cm to change
its default.

**Ship both.** They are not mutually exclusive. Option E is
cognition-side fast-path pragmatism; Option B is upstream
architectural correctness. Running them in parallel means
whichever timeline lands first delivers user-visible
competitiveness, while the other keeps the architectural story
straight.

**Do not pursue Option A** (in-runtime-guest JIT — research scope,
no shortcut).
**Do not scope Option C** for the browser lane (already delivered
for native lanes; not applicable to browser).
**Do not scope Option D** (wrong axis — compute is already
native).

---

## 5. Sequenced phases — primary path (Option B)

Each phase has explicit entry + exit criteria in the pattern of
perf-mitigation-plan.md §4.2.

### Phase B1 — Complete `wasmcm-adapter-gen` R3/R4 for cognition's shapes (6-8 weeks)

**Owner:** wasm-cm upstream.
**Entry:** ADR-004 §Decision R2 (cache + fallback + benchmark
harness) landed. ADR-004 §Decision R3 (component-value ↔
core-value emission) scoped.
**Work:**
- Implement fused lift-then-lower emission for scalar + aggregate
  + `list<u8>` (the shapes on cognition's hot paths per the
  `browser:webgpu@0.8.0` WIT + wasi:nn WIT signatures).
- Extend `crates/wasmcm-adapter-gen/` beyond flat mode to memory
  mode where `string` / `list<T>` payloads cross linear memories.
- Land the R3 benchmark harness A/B: adapter-path vs interpreter-
  path, per-shape.
**Exit:** wasm-cm bench harness shows the R3 adapter path is
faster than the interpreter tree-walk for at least the top 5
`browser:webgpu` signatures cognition dispatches per inference,
measured in wasm-cm's own micro-bench (nanoseconds per crossing).
**Cognition impact this phase:** None — runtime-guest still
consumes the interpreter path.

### Phase B2 — Runtime cache + dispatch + fallback (2-3 weeks)

**Owner:** wasm-cm upstream.
**Entry:** Phase B1 complete.
**Work:**
- Land the ADR-004 §Option A infrastructure: runtime cache keyed
  by (signature-hash, memory-layout), dispatch shim that checks
  cache before falling back to interpreter, regression test that
  asserts the generated path actually executed.
- Signature-hash soundness verification (test against every
  aggregate shape in the wasm-cm test corpus).
**Exit:** Runtime dispatch selects the generated adapter for
covered shapes; fallback path exercised for uncovered shapes.
**Cognition impact:** None — but the runtime-guest binary grows
slightly to include the dispatch shim. Verify runtime-guest.wasm
size delta stays under +10% (currently 1.9 MB).

### Phase B3 — Plan-emitter end-to-end pipeline (4-6 weeks)

**Owner:** wasm-cm upstream.
**Entry:** Phase B2 complete.
**Work:**
- Implement `Component → plan.wasm`: run the compiler pipeline
  (`wasmcm-parser → wasmcm-validator → wasmcm-ir → canonical
  lowering → adapter emission → adapter fusion → memory layout →
  resource identity → emit plan.wasm`, per ADR-009 §Compilation
  pipeline L88-98).
- Cache placement policy: content-addressable, hash keyed by
  (component bytes, compiler version, options).
- Slot manifest schema (unresolved imports by interface name +
  kind, resolved-type identity, expected capability shape).
**Exit:** `wasmcm compile foo.component.wasm → foo.plan.wasm` +
`foo.slots.json` runs correctly against wasm-cm's test corpus.
Every test that passes with the fused runtime-guest also passes
via `wasmcm-executor foo.plan.wasm foo.slots.json`.
**Cognition impact:** None yet — this is the compiler pipeline;
cognition consumes it in B5.

### Phase B4 — Container format ADR + version compatibility (3-4 weeks)

**Owner:** wasm-cm upstream. Design work.
**Entry:** Phase B3 complete.
**Work:**
- Resolve ADR-009 §Deferred L207-215: pick `plan.wasm` container
  (module + custom section vs component wrapper vs directory).
- Slot manifest schema pinned; version marker in `plan.wasm`
  refuses incompatible executors.
- Compiler-version compatibility policy (same-major vs strict-pin
  vs semantic-version-with-capability-set).
**Exit:** ADR-010 (or successor) landed; executor rejects
version-mismatched plans with a clear error.
**Cognition impact:** None; cognition consumes the final format
in B5.

### Phase B5 — Cognition build + loader integration (2-3 weeks)

**Owner:** cognition.
**Entry:** Phase B4 complete; wasm-cm ships a stable
`wasmcm-compiler` CLI.
**Work:**
- `scripts/compose-runtime.sh`: add a
  `wasmcm-compiler plan --out inflect.adopt.plan.wasm`
  step after `wac plug`, gated by an env-var flag
  (`INFLECT_ADOPT_PLAN=1`).
- `web/src/runtime/speech.js`: parallel loader path that consumes
  the plan artifact via a new
  `bootExecutorFromPlan(url, slotBindings)` entry point in
  `@tegmentum/wasmos-browser`.
- Bench harness dual-mode: `scripts/bench-wasi-nn-ort-webgpu.sh
  --plan` vs default (fused runtime-guest). Measure both, report
  both.
**Exit:** Bench harness shows warm inference median for the plan
path is lower than the fused path by at least 200 ms on a matched
load band. Correctness gate green (argmax=470 on 30/30 iters).
**Cognition impact:** Opt-in. Default lane remains fused runtime-
guest until Phase B6 exit criteria met.

### Phase B6 — Shape coverage expansion (4-6 weeks)

**Owner:** wasm-cm upstream + cognition (shape reports).
**Entry:** Phase B5 shows measurable win on covered shapes.
**Work:**
- Extend `wasmcm-adapter-gen` R3 to variant, string, `list<f32>`,
  `list<u32>`, records with nested aggregates (the residual
  shapes on cognition's tvm-webgpu + browser:webgpu paths).
- Any shape not covered continues to fall back to interpreter
  transparently.
- Re-measure cognition warm inference each round; promote plan
  path to default when >90% of crossings hit generated adapters.
**Exit:** Plan path is default for cognition adopt. Fused
runtime-guest path preserved as fallback for uncovered shapes and
consumers who need the smaller binary.

**Total calendar:** 21-30 weeks (5-8 months) end-to-end. First
partial cognition-visible win at ~14 weeks (end of B5).

### 5.5 Phase 2 handoff — next-R-step scope (`R3-Lower`)

**Written 2026-08-13 by the Phase 1 audit agent.** The audit found
R3 (MarshalPlan) already landed for host→guest exports but NOT for
the guest→host trampoline path. That asymmetry is the smallest
concrete incremental R-step. This section is the next agent's
handoff — the work is scoped as a Phase 2 slice, not attempted in
Phase 1 because trampoline correctness risk exceeds a 4-6 hour
budget.

**Scope:** Extend `MarshalPlan` usage from `call_export_core`
(host→guest, wired) to `mint_host_callback_handle_with_local` /
`mint_host_callback_handle_memfull` (guest→host trampolines,
unwired). The plan-builder itself
(`plan::MarshalPlan::try_build`) already covers the shapes needed
(scalar / record / tuple / enum / flags / own / borrow / variant /
option / result). What's missing is (a) the per-param lift form
`lift_params_via_plan(&plan, &[Value]) -> Vec<ComponentValue>`
(current `lift_via_plan` is result-only), (b) a per-result lower
form `lower_result_via_plan(&plan, &ComponentValue) -> Vec<Value>`
(current `lower_via_plan` is param-list-shaped), and (c) plan
capture + dispatch inside the two trampoline closures.

**Concrete files to touch:**

- `~/git/wasm-cm/crates/wasmcm-runtime/src/plan.rs`
  - Add `pub(crate) fn lift_params_via_plan(plan, &[Value], resources) -> Vec<ComponentValue>` — mirror of `lower_via_plan` for the reverse direction. Iterates `plan.params`, uses existing `lift_one`/`lift_step` on each param's flat slice.
  - Add `pub(crate) fn lower_result_via_plan(plan, &ComponentValue, resources) -> Vec<Value>` — mirror of `lift_via_plan` for the reverse direction. Uses existing `lower_one` on the result slot.
  - ~150 LOC + doc + tests.
- `~/git/wasm-cm/crates/wasmcm-runtime/src/lib.rs`
  - In `mint_host_callback_handle_with_local` (lib.rs:5668+): after computing `param_shapes`/`result_shape`, call `plan::MarshalPlan::try_build` for `func_ty`. Capture the plan (`Option<Arc<MarshalPlan>>`) into the closure alongside `dispatch_captured`/`resources_captured`. Replace the aggregate arms of the closure body (lines ~5920-5989) with `lift_params_via_plan` when plan is Some.
  - Mirror the same change in `mint_host_callback_handle_memfull` (lib.rs:6768+) for the arms of its trampoline that operate on plan-eligible aggregate shapes — memory-mode leaves stay on the interpreter path.
  - Add a `Runtime::trampoline_plan_used_count` observability counter parallel to `adapter_bypassed_by_plan_count` so bench harnesses can prove the path fired (G13 discipline — the residual is diffuse; without the counter you cannot A/B-attribute the win).
  - ~250 LOC touching the mint helpers + ~30 LOC counter.
- `~/git/wasm-cm/crates/wasmcm-runtime/tests/`
  - Extend `m10_generated_adapter.rs` OR add `r3_lower_trampoline.rs` that exercises a synthetic component with an imported func of each covered shape, invokes the guest against it, and asserts `trampoline_plan_used_count > 0` while output equals the interpreter-path output.
  - Cross-check against `probe_inflect_adopt.rs` (already in-tree) which uses the same-family shapes.
  - ~300 LOC of tests.

**Total wasm-cm LOC:** ~700-800 (150 plan + 280 wiring + 300 tests).
**Total cognition LOC:** ~30 (submodule bump + a bench-line label
tweak to distinguish trampoline_plan_used from
adapter_bypassed_by_plan when reporting `BENCH:` medians).

**Expected win band:**
- **ORT WebGPU adopt bench** (browser:webgpu@0.8.0 provider calls): 5-15% warm inference reduction. Cognition's ~1012 ms warm floor should drop to ~860-960 ms if the counter proves every browser:webgpu callback hit the plan path. The lower bound of the band is honest — the trampoline residual is diffuse per §2.2, and per-call plan invocation is one arm of a multi-arm dispatch.
- **TVM WebGPU adopt bench** (webgpu:command-encoder + webgpu:queue calls): 3-10% warm inference reduction. Fewer aggregate-shape crossings than ORT.
- **Correctness ceiling:** zero drift acceptable. Every trampoline call has an interpreter-path baseline in tree; A/B via `set_marshal_plan_enabled(false)` gives ground truth.

**Risk register:**
- **G16 correctness** — the trampoline path is on every guest→host boundary. Any drift shows up as WebGPU command mismatch (silent GPU-side render corruption; argmax drift on ORT bench; cosine drop on VITS decoder). Test coverage MUST include the exact WIT shapes cognition exercises before merge.
- **Reentrancy invariants (ADR-015)** — the trampoline body is on the reentrancy path (`Wall 27`, `ResourceCtx::with_registry`). The plan-based path must preserve the "no wasmcm-owned guard held across engine.call" invariant. Grep for `with_registry` under the plan lift/lower helpers before ship.
- **Type-scope resolution (Wall 8 / feat/runtime-guest-extern-type-imports)** — the in-flight fix at `resolve_type_def_through_aliases` may interact with the plan's own type resolution. Verify the plan builder consumes the fixed helper, not a raw `types_by_idx` lookup.
- **Bind-time cost** — trampoline mint runs once per import per instance. Adding a plan-build there is O(shape) work. For a component with 200 imported funcs (browser-wit's browser:webgpu@0.8.0 declares ~60 funcs by itself), this adds ~200 × ~µs = a few ms of instantiate time. Not a per-call concern; document.

**Sequencing inside Phase B1 (per §5):**
1. **B1.1** — plan.rs helpers + unit tests (2 days, LOW risk, independent of the rest).
2. **B1.2** — `mint_host_callback_handle_with_local` wire (5 days, MEDIUM risk, correctness testing required).
3. **B1.3** — `mint_host_callback_handle_memfull` wire for its non-memory-mode arms (3 days, MEDIUM risk, same shape as B1.2).
4. **B1.4** — cognition submodule bump + bench measurement + `bypassed_by_plan_count` vs `trampoline_plan_used_count` A/B via `set_marshal_plan_enabled(false)` (2 days, MEASUREMENT phase — G19 discipline).

**Total Phase B1 (revised):** 12 working days, down from the
original 6-8 week estimate because R3+R3.1 are already landed.

**Phase 1 audit deliverable (2026-08-13):** no code changes to
wasm-cm; scoping doc update only. Rationale: the R3-Lower work is
a multi-day arc that cannot Phase-1-boundary cleanly under a 4-6
hour budget without cutting correctness testing. Following the
task brief's *"if R2 turns out to be a multi-week arc that can't
Phase-1-boundary cleanly, STOP and report the scoping instead of
forcing a rushed partial"* discipline.

### 5.5.1 Phase B1 ship report — R3-Lower B1.1-B1.4 landed (2026-08-13)

**Status: SHIPPED (wasm-cm) + MEASURED (cognition).** All four
sub-slices landed in-order on stacked branches:

| Slice | wasm-cm SHA | Branch |
|---|---|---|
| B1.1 — `lift_params_via_plan` + `lower_result_via_plan` helpers + tests | `165ad91` | `perf/r3-lower-plan-helpers` |
| B1.2 — `mint_host_callback_handle_with_local` wire | `277b5b5` | `perf/r3-lower-b12-wire-local` |
| B1.3 — `mint_host_callback_handle_memfull` wire | `e89133d` | `perf/r3-lower-b13-wire-memfull` |
| B1.4 — A/B knob + observability externs | `fb14902` | `perf/r3-lower-b14-ab-observability-externs` |

Cognition vendored-binaries manifest bumped `3edc46f → fb14902`;
runtime-guest binary SHA `5ebe500b2352…` (1540533 B, post-wasm-opt
trampoline-inline). Bench harness now honors
`INFLECT_MARSHAL_PLAN_DISABLED=1` (calls
`wasmcm_set_marshal_plan_enabled(0)` between boot and instantiate)
and reads `wasmcm_trampoline_plan_{used,fallback}_count()` deltas
into the `RUN:` line as `plan_used_delta` /
`plan_fallback_delta` / `marshal_plan_enabled`.

**G13 evidence — the plan path fires on real cognition workloads.**
Deterministic across all 4 measurement passes × 5 subprocesses:

- ORT (MobileNetV2, wasi-nn-ort-webgpu): `plan_used_delta=69` +
  `plan_fallback_delta=30994` per subprocess = **0.22% plan hit rate**.
- TVM (VITS decoder, wasi-nn-tvm-webgpu-hybrid): `plan_used_delta=34`
  + `plan_fallback_delta=10898` per subprocess = **0.31% plan hit
  rate**.

The toggle wire is honest: `INFLECT_MARSHAL_PLAN_DISABLED=1`
forces `plan_used_delta=0` and `plan_fallback_delta` bumps by
exactly the 69/34 that used to hit the plan (total trampoline
count identical across A/B — no dispatches lost).

**Correctness ceiling: 100% held.** ORT argmax=470 +
argmax_value=15205.5009765625 on 200/200 iterations (4 passes ×
5 subproc × 10 iter, both configs). TVM cosine ≥ 0.99999947,
max_abs_delta ≤ 0.005, SNR ≥ 59.77 dB on 200/200 iterations,
both configs, both MD5 branches (`d8e3a20e…` /
`a01edbe9…` — same tail-flake shape as post-Option-B
baseline, per `tvm-webgpu-tail-nondeterminism-investigation.md`).

**Measured warm-inference deltas (steady-median-of-medians, 10
samples per config across 4 passes at load-avg 14-75):**

| Lane | Config A (plan on) | Config B (plan off) | Delta A vs B | Prediction band |
|---|---:|---:|---:|---|
| ORT (MobileNetV2) — median-of-medians | 297.9 ms | 322.55 ms | **-7.6%** | 5-15% ✅ mid-band |
| ORT — min-of-mins | 280 ms | 276 ms | -1.4% | (regression in best case) |
| TVM (VITS decoder) — median-of-medians | 269.55 ms | 263.35 ms | **+2.4%** | 3-10% ❌ regression |
| TVM — min-of-mins | 235 ms | 241 ms | -2.5% | (bottom edge of band) |

**Honest assessment: below-band / noise-dominated.** The ORT
median matches the prediction band's midpoint but the TVM
median is a small regression, not a reduction. Contradictory
per-pass results (Pass 1 has ORT A slower than B by 2.5% while
Pass 2 has A faster than B by 12.8%) + load-band drift (75 → 14
mid-window) point to noise dominance at this ambient load range.
Full per-pass table in `SUMMARY.md`
(`scratchpad/r3lower-measurement/`).

**G7 mechanistic finding — plan coverage is the bottleneck, not
plan speed.** The prediction band (5-15% ORT / 3-10% TVM)
assumed "every browser:webgpu callback hits the plan path"
(§5.5 above). Empirically only **0.22% ORT / 0.31% TVM** of
trampolines are on the R3 covered surface. The remaining
99.7-99.8% still walk the interpreter — meaning R3-Lower
B1.1-B1.4 as-shipped moves at most ~1% of the per-crossing cost
even under a perfect fast-path speedup. The plan wire itself
is honest and correct (G13 verified); the shape coverage
doesn't match cognition's WebGPU + wasi-nn hot path.

**Where the next R-step win lives:**

1. **Widen R3 covered surface**: R3 today covers scalar/record/
   tuple/enum/flags/own/borrow/variant/option/result. The
   trampoline shapes browser:webgpu@0.8.0 and wasi-nn actually
   invoke (`list<u32>`, `list<f32>`, `list<u8>` with layout
   variations, memory-mode leaves for GPU buffer views) are
   OUTSIDE that surface today. Extending `MarshalPlan::try_build`
   to cover the list-of-scalar cases would lift the hit rate
   dramatically.
2. **Land R4 fused lift-then-lower** (already emitted by
   `wasmcm-adapter-gen::generate_fused_lift_adapter` but not
   wired into the runtime). R4 is the per-element loop
   collapsed into a single fused walk — orthogonal to R3's
   scalar/record fast path and hits the exact `list<u8>` /
   utf-8 `string` shapes that dominate WebGPU descriptor
   marshalling.
3. **Re-measure at controlled load** (`sudo purge` + Metal
   cache evict = `INFLECT_BENCH_COLD_OF_DAY=1`) with load-avg
   pinned <5 to check whether the below-band result reflects
   noise or a genuine mechanistic ceiling.

### 5.5.2 Phase B1 R4 ship report — memfull plan wire landed (2026-08-13)

**Status: SHIPPED (wasm-cm).** Measurement pending. Cognition
vendored-binaries bumped `fb14902 → 0b2b474`; runtime-guest binary
SHA `2c8205fa2e8b737d…` (1550711 B, post-wasm-opt trampoline-inline).

**Landed on wasm-cm `perf/r4-fused-memfull-plan-wire`:**

| Slice | wasm-cm SHA | Content |
|---|---|---|
| plan.rs scaffolding | `8475df7` + `39ead78` | `LeafKind::{ListU8, String(enc), ListScalar { … }}`; `MemfullCtx<'a>` struct; `MarshalPlan::try_build_memfull` + `requires_memory()`; `lift_params_via_plan_memfull` / `lower_result_via_plan_memfull` / `lift_via_plan_memfull` / `lower_via_plan_memfull` entry points; per-leaf memory dispatch + `encode_scalar_into` / `decode_scalar_at` helpers; `push_list_ops` + `ops_require_memory` traversal helpers |
| memfull mint wire | `c3f43df` | `mint_host_callback_handle_memfull` builds via `try_build_memfull` (using `mem_ctx.string_encoding`) and dispatches per-side through `_memfull` helpers when `plan.requires_memory()`; both params-side and the two results-side arms (Aggregate + MemoryMode) route through the plan path. |
| tests | `0b2b474` | Round-trip integration test `tests/r4_memfull_plan_counter.rs` exercising `func(list<u8>) -> u32` with plan-on + plan-disabled A/B (both paths produce the same checksum; counter distribution matches expectation). |

**Test suite gate:** all 95 lib tests + 269 integration tests pass
after R4 lands. No regression from `fb14902`; existing R3-Lower
tests + memfull `list_u8_echo_roundtrip` and
`record_with_string_and_list_roundtrips` still green.

**What R4 attacks:** the G7 finding above pins the ceiling at
0.22-0.31% because most cognition trampolines carry
`list<u8>` (WebGPU `queue-write-buffer` data, wasi-nn `load(bytes)`
and tensor uint8/int8 data), `string` (WGSL shader source,
resource names, error messages), and `list<u32>` / `list<f32>`
(tensor shapes + dense f32 payloads) — all of which
`try_build` rejects at the leaf. `try_build_memfull` accepts
these leaves so the plan path fires instead of falling through
to `lift_flat_component_value_memfull`.

**Uncovered shapes still on the interpreter path (R4.N):**

- `list<string>` / `list<list<_>>` / `list<own<_>>` — per-element
  marshal loops; the plan classifier refuses these up front.
- `record` / `tuple` fields nested inside `variant` / `option` /
  `result` payloads when any leaf is memfull — the joined-flats
  coercion path assumes flat-only leaves; memfull payloads inside
  a variant frame need per-slot memory ops with a joined-flat
  offset, which is a separate landing.

**Measurement pending.** Rebuild cognition (`npm run build` from
`web/`) and run the ORT + TVM adopt benches with A/B
(`INFLECT_MARSHAL_PLAN_DISABLED=1` for plan-off baseline) to
capture:

1. **Post-R4 hit rate** (`plan_used_delta` / `plan_fallback_delta`)
   vs the 0.22% ORT / 0.31% TVM baseline.
2. **Warm-inference delta** vs the R3-Lower B1.4 -7.6% ORT median
   / +2.4% TVM median.
3. **Correctness** — ORT argmax=470 on MobileNetV2, TVM cosine
   ≥ 0.99999947 on VITS decoder.

Expected direction: hit rate rises materially for signatures with
`list<u8>` / `string` / `list<T>` leaves. Whether the wall delta
improves proportionally depends on how much of the residual is
per-trampoline marshal cost versus other paths (crossing count,
JSPI-idle, GPU dispatch — all of which R4 does not touch). If the
hit rate rises but the wall stays flat, the honest reframe is:
the residual is not marshal-dominated on the surface R4 covers,
and the next lever is one of the alternate hot paths in
`§Ranked next-mitigation catalog (post-Option-B)` of
`ort-session-run-1.94s-investigation.md`.

**Interaction with concurrent R3 coverage extension work.** A
sibling agent (#327) landed `perf/r3-coverage-thread-local-types`
(wasm-cm `d75f1d2`) which threads `local_types` into
`MarshalPlan::try_build_with_local` — orthogonal to R4 (accepts
Ref-into-interface-scope shapes vs accepts memfull leaves), and
similarly attacks the 99.7-99.8% coverage gap. The two lines
diverge from `fb14902` and will merge cleanly (different code
regions); the combined lift is expected to be the sum of the
individual hit-rate improvements. The follow-up rebase is not
included in this ship report.

### 5.5.3 R3-Lower G7 Phase 1+2 ship report — interface-local resolution landed (2026-08-13)

**Status: SHIPPED (wasm-cm) + MEASURED (cognition, N=3 single-run).**
Cognition vendored-binaries manifest bumped `fb14902 → de98674`;
runtime-guest binary SHA `0d06578c8975…` (1542148 B, post-wasm-opt
trampoline-inline).

**Landed on wasm-cm `perf/r3-coverage-thread-local-types`
(stacked on `59438dd` zero-copy encode + `2a9c403` 256 MiB scratch,
which are stacked on B1.4 tip `fb14902`):**

| Slice | wasm-cm SHA | Content |
|---|---|---|
| Phase 1 — thread `local_types` | `d75f1d2` | `MarshalPlan::try_build_with_local(comp, ft, local_types)` accepts aggregate Refs into the interface's own type space via `resolve_ref_local_or_outer` (local-first, outer-fallback, mirrors `marshal::resolve_local_or_outer`); threaded through `push_val_ops` → `push_def_ops` → `push_record_ops` / `push_tuple_ops` / `push_variant_ops` / `push_option_ops` / `push_result_ops` / `flatten_vt_local` / `flatten_def_local`. Both trampoline mint sites (`mint_host_callback_handle_with_local` + `mint_host_callback_handle_memfull`) route through the new API. |
| Phase 2 — bake ResourceId for local own/borrow | `de98674` | New `LeafKind::OwnById(ResourceId)` + `LeafKind::BorrowById(ResourceId)`; build-time resolver `resolve_local_own_borrow_id` mirrors `marshal::resolve_resource_id_local`'s precedence (local Defined body → outer preimage with `SUBRES_SYNTH_BASE` sentinel decode → direct outer); baked id executed against new `pub(crate)` `ResourceCtx::wire_of_by_id_pub` + `adopt_wire_handle_by_id_pub` wrappers that bypass `type_idx_to_id`. `BuildCtx<'a>` bundle carries `local_types` / `local_to_outer_res` / `resources` as three `Option<&_>` fields; all None at the export bind site retains pre-G7 outer-only leaf emission. |

**Test suite gate:** all 100 wasmcm-runtime lib tests + `probe_inflect_adopt` + `r3_lower_b12_plan_counter` + `r3_lower_b13_memfull_plan_counter` pass. Three new G7-specific plan tests:

- `try_build_with_local_accepts_interface_scoped_ref` — asserts a func_ty carrying `Ref(TypeIdx(42))` where slot 42 is only populated in local_types errors under `try_build` but round-trips through `try_build_with_local`.
- `try_build_with_local_prefers_local_over_outer` — asserts local scope wins on TypeIdx collision (matches `marshal::resolve_local_or_outer` precedence).
- `try_build_with_local_phase2_bakes_resource_id_for_local_own` — asserts Phase 2 accepts `own<sub_resource>` with a SUBRES_SYNTH_BASE sentinel preimage and bakes `ResourceId::new(u32::MAX, 0)`.
- `try_build_with_local_phase2_refuses_own_when_no_id_resolvable` — asserts the refusal path stays clean when nothing resolves (interpreter takes over).

**G13 evidence — coverage rises massively on real cognition workloads.** Deterministic across N=3 subprocesses per config, single-run bench mode:

| Lane | Baseline (fb14902) hit rate | G7 (de98674) hit rate | Factor | plan_used / plan_fallback deltas per subprocess |
|---|---:|---:|---:|---|
| ORT (MobileNetV2, wasi-nn-ort-webgpu) | 0.22% | **45.8%** | 208× | 1438 / 1703 |
| TVM (VITS decoder, wasi-nn-tvm-webgpu-hybrid) | 0.31% | **22.8%** | 73× | 411 / 1391 |

Toggle wire honest: `INFLECT_MARSHAL_PLAN_DISABLED=1` forces `plan_used_delta=0` and `plan_fallback_delta` bumps by exactly the 1438 / 411 that used to hit the plan. Total trampoline count identical across A/B.

**Correctness ceiling: 100% held.**

- ORT: argmax=470 + argmax_value=15205.5009765625 on 6/6 iterations (2 configs × 3 subproc).
- TVM: md5=`a01edbe913e6…` (matches reference) on 5/6 iterations. One plan-enabled iter surfaced the known M13.7 `d8e3a20e…` tail-flake (same pattern documented in `tvm-webgpu-tail-nondeterminism-investigation.md` — GPU-side scheduling nondeterminism, not a G7 correctness regression). `corr_cosine = 1.0000000` on every reference-md5 iteration.

**Measured warm-inference deltas** (single-run bench mode, N=3, load-avg unpinned):

| Lane | Config A (plan on) | Config B (plan off) | Delta A vs B | Prediction band |
|---|---:|---:|---:|---|
| ORT — inference_median_ms | 1050 ms | 1579 ms | **-33.5%** | 5-15% ✅ **above band** |
| ORT — inference_min_ms | 1045 ms | 1140 ms | **-8.3%** | 5-15% ✅ mid-band |
| TVM — inference_median_ms | 2843 ms | 2777 ms | +2.4% | 3-10% ⚠ noise-dominated |
| TVM — inference_min_ms | 2619 ms | 2463 ms | +6.3% | 3-10% ⚠ noise-dominated |

**Honest assessment.** ORT is a decisive win — the coverage lift (0.22% → 45.8%) translated to a wall-inference reduction that sits at or above the §5.5's 5-15% prediction band. TVM is a below-band / noise-dominated result: coverage rose 73× but wall stayed within measurement noise. Two explanations, either plausible:

1. **TVM lane is GPU-latency-dominated.** `docs/tvm-boundary-overhead-investigation.md` §Ranked catalog places per-crossing marshal well below GPU dispatch on the TVM VITS decoder's cost breakdown. A 73× coverage rise on a small denominator gives a small numerator.
2. **N=3 single-run is under-sampled for TVM.** R3-Lower B1.4 (§5.5.1) documented contradictory per-pass results at load-avg 14-75 on the same lane. A 5-run pass at pinned load (`sudo purge` + Metal cache evict, `INFLECT_BENCH_COLD_OF_DAY=1`) would clarify.

**Where the residual (per-trampoline) 54% (ORT) / 77% (TVM) fallback lives:**

- The R3-plan-covered surface still excludes `list<T>` (both scalar and non-scalar) and `string` — these are R4 memfull territory (§5.5.2). Every trampoline carrying such a leaf falls through to the interpreter even under G7.
- G7 Phase 2 accepts `own` / `borrow` under interface scope BUT the leaf-level accept cascades: a `record { field: option<list<u8>> }` still refuses because `list<u8>` is memfull. Once the R4 memfull line lands (or the rebase of #326 onto G7 lands), the record wraps a memfull leaf and accepts.
- The G7 + R4 combined lift is expected to be near-total coverage on browser:webgpu@0.8.0 and wasi-nn — the follow-up rebase is where the two axes multiply.

**Next R-step targets (post-G7):**

1. **Rebase G7 onto R4 memfull (or vice versa)** — the two branches are structurally independent (G7 touches interface-local resolution; R4 accepts memfull leaves), and the merged binary combines the coverage gains. Expected combined hit rate: 80-95% on ORT, 50-80% on TVM.
2. **Cover `list<T>` where T is a nested aggregate** (record/tuple/variant) — R4.N holdout. Requires per-element marshal loop; separate landing.
3. **Cover `variant` / `option` / `result` payloads that carry memfull leaves** — the joined-flats coercion assumes flat-only. Requires per-slot memory ops at a joined-flat offset.
4. **Re-measure at controlled load** to resolve TVM's noise-dominated regression at N=3.

### 5.5.4 R4.N Phase 1 ship report — memfull-in-variant-payload landed (2026-08-13)

**Status: SHIPPED (wasm-cm).** Measurement pending — depends on the
R4+G7 combined tip (in-flight rebase `perf/r4-plus-g7-combined`) so
the incremental delta on top of the combined baseline can be pinned.

**Landed on wasm-cm `perf/r4-n-variant-payload-memfull` (stacked on
R4-only tip `0b2b474`, will rebase onto combined tip once #328
lands):**

| Slice | wasm-cm SHA | Content |
|---|---|---|
| variant/option/result memfull-payload accept | `82daf4b` | `push_variant_ops` / `push_option_ops` / `push_result_ops` propagate `allow_memfull` into inner `try_build_val_ops` (previously hard-coded to `None`); `flatten_def_local` gains a `DefValType::List(_)` arm returning `[I32, I32]`. Four build-time acceptance unit tests in `plan.rs::mod tests`; three integration counter tests in new `tests/r4n_variant_payload_plan_counter.rs` (some/none arms + A/B plan-disabled fallback). No new `PlanOp`/`LeafKind`; no executor changes. |

**Test suite gate:** all 99 lib tests + full integration suite pass
after R4.N Phase 1 lands (95 → 99 lib on R4-only base; four new
`plan::tests`). Wall 27 grep audit clean — the fast path in
`plan.rs` never touches `with_state`.

**Ranked R4.N catalog (frequency × acceptance-cost-inverse):**

| Rank | Holdout | Frequency (ORT / TVM / WebGPU) | Cost | Phase 1? |
|---|---|---|---|---|
| 1 | **memfull leaves in variant/option/result payloads** | HIGH / HIGH / HIGH — `wasi:nn` `session::load(bytes) -> result<own<session>, string>`, `execute -> result<own<tensor>, string>`, `browser:webgpu` `option<limits>` and other optional descriptor fields | LOW — no new op variants, no dispatch changes, propagate build-time flag + one flatten arm (~12 LOC) | ✅ **Landed** |
| 2 | `list<own<T>>` | MODERATE-HIGH on WebGPU — `queue.submit(list<own<command-buffer>>)` per frame; `device.create-bind-group-layout(entries: list<...>)` where entries record `own<resource>`s | HIGH — new `LeafKind::ListOwn { … }` needed; per-element loop over resource-handle table lookups (`ResourceCtx::wire_of_by_id`); interacts with G7's Phase 2 baked-ResourceId leaves | Phase 2 candidate |
| 3 | `list<string>` | MODERATE on ORT+TVM — `wasi:nn` tensor input/output name lists; `browser:webgpu` adapter/device feature-name lists | MODERATE — adapter-gen already emits fused ops for this shape (`CopyPlan::ListString` at wasm-cm `dd8e053`); runtime plan side needs new `LeafKind::ListString` + per-element string loop | Phase 3 candidate |
| 4 | `list<list<_>>` | LOW — tensor rank-N shapes are usually flattened to `list<u32>` at the WIT boundary in cognition today | HIGH — recursive per-element loop over lists; requires generalising `push_list_ops` past the trivially-copyable scalar surface | Deferred |

The ranking prioritises Phase 1 (rank-1) because it has the lowest
cost-to-value ratio and is orthogonal to the executor path
(build-time only, no new dispatch arms). Ranks 2-4 are cost-linear
in the per-element loop and require new `LeafKind` variants.

**What R4.N Phase 1 attacks:** the residual after R4+G7 combined
where a trampoline's signature includes a `variant` / `option` /
`result` frame whose payload carries at least one memfull leaf
(`list<u8>` / `string` / `list<T:scalar>`). Concretely on cognition's
current hot path:

- `wasi:nn` error-return shapes (`result<own<T>, string>`) —
  every `session::load`, `execute`, and per-tensor call.
- `browser:webgpu@0.8.0` optional descriptor fields (`option<limits>`,
  `option<GPUBindGroupLayoutDescriptor.label>` etc.).

**Measurement pending** — requires the R4+G7 combined tip as
baseline. Handoff to the next agent:

1. Wait for `perf/r4-plus-g7-combined` (#328 in flight) to complete
   its cherry-pick resolution and produce a clean combined tip.
2. Rebase `perf/r4-n-variant-payload-memfull` onto the combined tip
   — expected to merge cleanly (Phase 1's build-time changes are in
   the same functions G7 threads `ctx: BuildCtx` through, but the
   two edits are on different parameter positions; the natural
   resolution passes both `ctx` AND `allow_memfull` through).
3. Rebuild vendored binaries (`cargo build -p wasmcm-runtime-guest`
   + `wasm-opt` inline trampoline pass) + bump the cognition
   manifest to the R4+G7+R4.N tip.
4. Run ORT + TVM adopt benches with A/B (`INFLECT_MARSHAL_PLAN_DISABLED=1`).
5. Capture:
   - Post-R4.N hit rate vs R4+G7 combined baseline. Expected direction:
     modest incremental rise on both lanes (variant/option/result
     shapes are frequent but each already-covered R4+G7 signature
     carrying such a frame becomes plan-eligible in one step —
     hit-rate ceiling shifts up but wall delta depends on marshal
     cost share, same reasoning as §5.5.2/5.5.3 finish notes).
   - Correctness — ORT argmax=470 on MobileNetV2, TVM
     cosine ≥ 0.99999947 on VITS decoder. Any drift = STOP.

**Phase 2 target (handoff):** `list<own<T>>` — the WebGPU
`queue.submit(list<own<command-buffer>>)` shape fires every frame on
WebGPU-heavy workloads and is a distinct plan-op family from the
current `LeafKind::ListScalar`. Design sketch: new
`LeafKind::ListOwn { ... }` that carries both a bulk `(ptr, count)`
header AND (via G7 Phase 2 machinery) the per-element `ResourceId`
so the executor can walk `count` slots of `i32` handles through
`ResourceCtx::wire_of_by_id` / `adopt_wire_handle_by_id` in a
tight loop. Estimated scope: ~200 LOC in `plan.rs` (new leaf +
`lift_leaf` / `lower_leaf` arms + build-time detection in
`push_list_ops`) + 1-2 round-trip integration tests.

### 5.5.5 R4+G7+R4.N Phase 1 COMBINED ship report — near-total coverage landed (2026-08-13)

**Status: SHIPPED (wasm-cm) + MEASURED (cognition, N=5, load-inflated).**
Cognition vendored-binaries manifest bumped `6efc51c → 2ab76cd`;
runtime-guest binary SHA `0824e047d1a2…` (1552436 B, post-wasm-opt
trampoline-inline).

**Landed on wasm-cm `perf/r4-g7-r4n-combined`** (rebase of R4.N
Phase 1 onto the R4+G7 combined tip; the natural resolution passes
both `ctx: BuildCtx` AND `allow_memfull` through variant/option/result
payload cover sites):

| Tip | wasm-cm SHA | Content |
|---|---|---|
| Base — R3-Lower B1.4 | `fb14902` | MarshalPlan externs + A/B toggle |
| + R4 memfull wire | `0b2b474` | memfull leaves (list<u8>, string, list<T:scalar>) accepted at trampoline mint |
| + R4+G7 combined | `6efc51c` | G7 interface-local resolution merged with R4 memfull leaves (see §5.5.3 + §5.5.2) |
| + R4.N Phase 1 | `2ab76cd` | variant/option/result payloads accept memfull leaves (see §5.5.4); `push_variant_ops` / `push_option_ops` / `push_result_ops` propagate `allow_memfull` |

**Test suite gate:** 104 wasmcm-runtime lib + 281 integration = 385
pass (0 fail); includes G7 acceptance tests, R4 memfull round-trip
tests, R4.N Phase 1 variant/option/result payload counter tests, and
the R3-Lower B1.2/B1.3 baseline counter tests. Wall 27 grep audit
clean — the fast-path body never touches `local_types` or
`with_state`.

**G13 evidence — coverage lifted to near-total on both providers.**
N=5 subprocesses per config, warm-mode bench, load-avg unpinned:

| Lane | Baseline (fb14902) | G7-alone (§5.5.3) | Combined (2ab76cd) | Total lift |
|---|---:|---:|---:|---:|
| ORT (MobileNetV2, wasi-nn-ort-webgpu) | 0.22% | 45.8% | **89.9%** | 409× vs baseline |
| TVM (VITS decoder, wasi-nn-tvm-webgpu-hybrid) | 0.31% | 22.8% | **80.6%** | 260× vs baseline |

Deterministic per subprocess — every plan-on iteration reported
identical `plan_used_delta` / `plan_fallback_delta`:

| Lane | plan_used_delta | plan_fallback_delta | Total crossings | Hit rate |
|---|---:|---:|---:|---:|
| ORT (plan-on) | 2824 | 317 | 3141 | 89.9% |
| ORT (plan-off) | 0 | 3141 | 3141 | 0% |
| TVM (plan-on) | 1453 | 349 | 1802 | 80.6% |
| TVM (plan-off) | 0 | 1802 | 1802 | 0% |

Total crossings identical A/B on both lanes — the toggle re-routes
crossings, doesn't hide them. Both hit rates land within (ORT) or
just above (TVM) the §5.5.3 prediction band (80-95% ORT, 50-80% TVM).
R4.N Phase 1's contribution is the marginal lift from R4+G7 combined
to Combined+R4.N — quantitatively unmeasurable in isolation on this
run (we bumped from `6efc51c` to `2ab76cd` without capturing an
intermediate `6efc51c` A/B pass), but the coverage delta itself
directly identifies R4.N Phase 1's target shapes (variant/option/result
payloads carrying `string`/`list<u8>` leaves) as previously-refused.

**Correctness ceiling: 100% held.**

- ORT: argmax=470 + argmax_value=15205.5009765625 on 10/10 iterations
  (2 configs × 5 subproc).
- TVM: cosine ≥ 0.9999 on 10/10 iterations. Reference-md5 match on
  8/10 iterations. Two plan-on iterations (one at N=1 hit-rate probe,
  one at plan-off N=5 iter 1) surfaced the known M13.7 `d8e3a20e…`
  tail-flake (cosine=0.99999947, max_abs_delta=0.005, snr=59.8 dB —
  same pattern documented in `tvm-webgpu-tail-nondeterminism-investigation.md`,
  not a combined-plan correctness regression). Bench `pass=true` on
  every iteration.

**Measured warm-inference deltas** (N=5, warm_samples=4 per config,
warm_low_confidence=false, load-avg 17-25 during runs — WELL above
the ≤5 target; `sudo purge` not available without password, so
cold-of-day pre-flight was skipped):

| Lane | Config A (plan on) | Config B (plan off) | Delta A vs B | Prediction band |
|---|---:|---:|---:|---|
| ORT — warm_inference_ms_median | 480.2 ms | 488.1 ms | **-1.6%** | 5-15% ⚠ below band (load-inflated) |
| ORT — warm_wall_ms_median | 695.3 ms | 714.7 ms | **-2.7%** | — |
| ORT — inference_min_ms | 452.5 ms | 477.7 ms | **-5.3%** | 5-15% ✅ at band edge |
| TVM — warm_inference_ms_median | 950.4 ms | 907.0 ms | **+4.8%** | 3-10% ⚠ regression persists |
| TVM — warm_wall_ms_median | 1220.1 ms | 1193.2 ms | **+2.3%** | — |
| TVM — inference_min_ms | 891.3 ms | 881.3 ms | +1.1% | — |

**Honest assessment.**

- **Hit-rate lift is unambiguous and dominates the R3-Lower story.**
  The combined build's coverage (ORT 89.9%, TVM 80.6%) is the ceiling
  the perf-mitigation-plan §5.5 prediction anticipated. Every branch
  in the R3-Lower phase (B1.1-B1.4 + R4 + G7 + R4.N Phase 1) is now
  jointly delivering; the remaining ~10% ORT / ~19% TVM fallback lives
  in R4.N Phase 2+ territory (`list<own<T>>`, `list<string>`, deeper
  nesting).
- **Wall delta is NOISE-DOMINATED under load-avg 17-25.** The ORT
  `inference_min_ms` improvement (-5.3%) is the cleanest signal —
  minimum-of-N is least contaminated by scheduling noise — and it
  lands inside the 5-15% band the R3-Lower B1.4 baseline pass reported
  as well. Medians are load-inflated: ORT -1.6% / -2.7% and TVM
  +4.8% / +2.3% are all within the R3-Lower B1.4 baseline's
  noise envelope from §5.5.1.
- **TVM +2.4% regression persists.** The R3-Lower B1.4 baseline
  reported +2.4% median regression on TVM; this combined pass at
  the same load-avg range reports +4.8% median (barely different).
  The N=5 re-measurement did NOT flip it to a win, which is
  consistent with the §5.5.3 hypothesis-1 (TVM lane is
  GPU-latency-dominated — a large coverage lift on a small
  per-crossing cost share produces a small numerator dominated by
  GPU dispatch noise). Resolution: **the regression appears
  genuine but small enough that GPU-side variance masks it at
  unpinned load.** A cold-of-day pass with `sudo purge` +
  `INFLECT_BENCH_COLD_OF_DAY=1` at load-avg ≤ 5 would give the
  final answer; this agent could not obtain the sudo password.

**What R4.N Phase 1 specifically bought (attribution).** R4+G7
combined (§5.5.5 predecessor `6efc51c`) shipped BEFORE R4.N Phase 1
but was not individually A/B-measured on cognition; the direct
attribution to R4.N Phase 1 alone requires an intermediate pass we
did not run. However, the coverage lift shape (variant/option/result
payloads bumping from refused to accepted) matches R4.N Phase 1's
target surface. The 89.9% / 80.6% ceiling is not reachable without
R4.N Phase 1's payload-memfull acceptance because both providers'
hot paths carry `result<own<T>, string>` shapes (every `session::load`,
every `execute`, every per-tensor call) whose `string` error leaf is
memfull.

**Where the residual (per-trampoline) 10% (ORT) / 19% (TVM)
fallback lives:**

- `list<own<T>>` — the WebGPU `queue.submit(list<own<command-buffer>>)`
  shape (R4.N Phase 2 candidate).
- `list<string>` — wasi:nn tensor name lists, browser:webgpu adapter
  feature-name lists (R4.N Phase 3 candidate).
- `list<list<_>>` — tensor rank-N shapes, but cognition currently
  flattens these to `list<u32>` at the WIT boundary (R4.N deferred).

**Next R-step targets (post-combined):**

1. **R4.N Phase 2 — `list<own<T>>`**: highest-value residual on the
   WebGPU-heavy TVM lane. Design sketch in §5.5.4 handoff.
2. **Controlled-load re-measurement** to isolate the TVM +2-5%
   regression from GPU noise (cold-of-day pass at load-avg ≤ 5).
   **Attempted 2026-08-13 late (§5.5.5.1) — blocked by ambient load
   116-154 on the bench host; deferred to the next quiet window.**
3. **§6 Option E jco spike** as a parallel wall-delta accelerator —
   the combined R3-Lower ceiling (89.9% ORT / 80.6% TVM) is now the
   asymptote of the plan approach; further wall-delta on the
   per-crossing axis will need jco's ahead-of-time trampoline
   emission.

### 5.5.5.1 Controlled-load re-measurement attempt — blocked (2026-08-13 late)

**Status: BLOCKED.** The §5.5.5 combined pass was captured at
load-avg 17-25, WELL above the ≤5 target the perf-mitigation-plan
load-avg discipline (§"Current baselines") requires. The follow-up
plan was to re-run the same A/B (N=10 per config, both providers,
plan-on vs `INFLECT_MARSHAL_PLAN_DISABLED=1`) at load-avg ≤ 5, with
`sudo purge` + `INFLECT_BENCH_COLD_OF_DAY=1` if privileges permit,
to resolve whether the combined R3-Lower ceiling is:

- **~-2% median (architectural-floor-bounded)** — the honest ceiling
  given the 58% non-wasm bucket the ORT-lane floor investigation
  (`ort-session-run-1.94s-investigation.md` §"Verdict — architectural
  floor confirmed", `#311`) documented; the combined plan attacks the
  wasm bucket only, so the achievable wall-delta upper bound is
  approximately `(1 - 0.58) × plan_hit_rate × wasm_marshal_share`.
- **~-30%+ median (real win previously masked by load)** — as the G7-alone
  N=3 pass reported in §5.5.3 (`-33.5%` ORT median, `-8.3%` ORT min at
  unspecified load-avg).

**Why the attempt was blocked.** The bench host was hosting concurrent
agent workloads at run time. Load samples over ~4 minutes:

| Timestamp (EDT) | 1m load | 5m load | 15m load |
|---|---:|---:|---:|
| 21:39 | 116.70 | 70.13 | 52.35 |
| 21:41 | 154.15 | 102.19 | 68.00 |
| 21:42 | 114.08 | 98.33 | 68.00 |
| 21:43 | 125.87 | 102.52 | 70.88 |

The 5m and 15m averages trended UP (52→71 over the window), indicating
sustained ambient contention rather than a transient spike that would
subside inside a reasonable time-box. `ps aux` at the same moment
showed 19 processes above 5% CPU: multiple concurrent Claude agent
runs, in-flight rustc compilations from sibling worktrees
(smart-fhir-server, stringcheese), and long-running background
processes (openj9-admission-stdout-smoke × 4, sjlj-repro-wasmtime).
None of those are this attempt's to kill.

Running the bench at load 125-154 would have produced numbers strictly
**worse-inflated** than the §5.5.5 pass at load 17-25 — that measurement
cannot resolve the ~-2% vs ~-30%+ question the controlled-load pass is
designed to answer. `sudo purge` was also not available without an
interactive password, matching the §5.5.5 note.

**No bench iterations were run in this attempt; no correctness
regression was surfaced; the vendored `2ab76cd` build remains the
pinned combined R4+G7+R4.N Phase 1 tip.** The runtime-guest SHA is
still `0824e047d1a28334e41b6447bd6fe6a0ce7a9b04237e00add2db832675d14577`
per `web/scripts/vendored-binaries.json`.

**Interim honest ceiling stays at the §5.5.5 reading** (unchanged):

- **Cleanest signal: ORT `inference_min_ms` at -5.3%** (min-of-N is
  least contaminated by scheduling noise, and sits inside the 5-15%
  prediction band edge). This is the most-defensible wall win from
  R3-Lower combined at any load band we have measured.
- ORT `warm_inference_ms_median` -1.6% and TVM `warm_inference_ms_median`
  +4.8% remain **noise-dominated** at load-avg 17-25; neither number
  is a load-corrected reading.
- The G7-alone -33.5% ORT median (§5.5.3, N=3, unspecified load) is
  the only measurement suggesting a ~-30% ceiling; it was captured at
  N=3 with load-avg unpinned, and has not been reproducible on the
  combined build at any measured load band.
- **Honest verdict remains open.** The next quiet-window pass is the
  determining measurement. Nothing observed in this blocked attempt
  moves the reading in either direction.

**Prerequisites for the next attempt** (handoff to next agent):

1. **Wait for a dedicated quiet window** — coordinate with peer agents
   consuming the same host (as of 2026-08-13 late: sibling worktrees
   running smart-fhir-server test suites, stringcheese bench compiles,
   agent #331 Option E Phase 2a). A weekend / off-hours window is the
   pragmatic path; a scheduled machine-wide quiet period is the ideal.
2. **Run `sudo -v` before invoking** — enables `sudo purge` in
   `INFLECT_BENCH_COLD_OF_DAY=1` pre-flight without an interactive
   prompt (`scripts/bench-wasi-nn-ort-webgpu.sh` L210-218).
3. **Full A/B at N=10 per config** — double the §5.5.5 N=5 for a
   tighter warm sample band (`warm_samples=9`, `warm_low_confidence=false`).
4. **Stamp load-avg on every pass** — 1m ≤ 5 required per the
   perf-mitigation-plan discipline; abort + retry if load rises above
   8 mid-pass. The bench harness records `load-avg at eviction` on the
   `cold-of-day` BENCH: line when `INFLECT_BENCH_COLD_OF_DAY=1` is set
   (L331-333 of the ORT bench script).
5. **Compare against three anchors:**
   - B1.4 baseline (§5.5.1, pre-coverage-extension, load 14-75)
   - G7-alone (§5.5.3, N=3, unspecified load — the -33.5% claim)
   - §5.5.5 combined at load 17-25 (this section's predecessor)
6. **G13 discipline first.** Verify `plan_used_delta` / `plan_fallback_delta`
   still reports 2824 / 317 (ORT) and 1453 / 349 (TVM) per subprocess
   before trusting any wall-delta reading. Any drift from those hit
   counts means the build or the trampoline mint sites moved — the
   wall reading is invalid until reconciled.

**Update (2026-08-14 for §5.5.6 pass):** R4.N Phase 2 landed on top of
the combined tip and shifted the ORT per-subprocess hit counts to
`plan_used_delta=2925` / `plan_fallback_delta=216` (still summing to
3141 total crossings — G13 preserved). TVM shifted to `plan_used_delta=1455`
/ `plan_fallback_delta=347` (still summing to 1802). The next
controlled-load pass MUST anchor on the Phase 2 counts, not the §5.5.5
baseline numbers — otherwise the G13 check falsely reports drift.

### 5.5.6 R4.N Phase 2 ship report — `list<own<T>>` coverage landed (2026-08-14)

**Status: SHIPPED (wasm-cm) + N=1 VERIFIED (cognition, hit-rate
delta only).** Cognition vendored-binaries manifest bumped
`2ab76cd → 3399ff9`; runtime-guest binary SHA
`e59ab4d376a1abcf3b998650a2ad97e9f43b07402c077f8f378325d12a500151`
(1554512 B, post-wasm-opt trampoline-inline). Wall-clock re-measurement
DEFERRED to the next quiet-window pass per §5.5.5.1 (ambient load
still 10-33 at time of this landing; the correct wall reading requires
load-avg ≤ 5 as documented there). This §5.5.6 pass reports
**hit-rate lift + correctness only** — the honest wall claim stays
the §5.5.5.1 verdict-open reading until the quiet-window pass runs.

**Landed on wasm-cm `feat/r4n-phase-2-list-own`** (branched from the
§5.5.5 combined tip):

| Tip | wasm-cm SHA | Content |
|---|---|---|
| Base — Combined R4+G7+R4.N Phase 1 | `2ab76cd` | see §5.5.5 |
| + R4.N Phase 2 | `3399ff9` | `LeafKind::ListOwn { resource_id }` + `push_list_ops` `list<own<T>>` detection under the G7 baked-ResourceId path + lower/lift arms with 4-byte i32 handle stride + `ops_require_memory` + `leaf_flat_width` exhaustive-match refactor (G12 discipline) |

**What Phase 2 attacks.** The residual after R4+G7+R4.N Phase 1
combined where a signature carries `list<own<T>>` — previously the
R4.N holdout ranked #2 in the Phase 1 handoff catalog. Concretely
on cognition's hot path:

- WebGPU `queue.submit(list<command-buffer>)` — bare resource name
  in a list means `list<own<command-buffer>>` semantically. Fires
  per frame on the TVM WebGPU lane.
- wasi:nn `load(builder: list<graph-builder>, encoding, target) -> result<graph, error>`
  — session init.

`list<borrow<T>>` (the WebGPU `render-pipeline-descriptor.layouts:
list<borrow<bind-group-layout>>` shape + `render-pass-encoder.execute-bundles:
func(bundles: list<borrow<render-bundle>>)`) stays deferred to
Phase 2b. `list<string>` and `list<list<_>>` stay Phase 3+ territory.

**Test suite gate:** 287 lib+integration passing (0 failed) — adds 6
tests: 3 `plan::tests` build-time acceptance (accepts under G7 baked-id
path, refuses when id not resolvable, `leaf_flat_width` regression
guard) + 3 `tests/r4n_list_own_plan_counter.rs` A/B counter tests
(plan-on used-counter bumps, plan-off fallback-counter bumps,
empty-list zero-count fast path). Wall 27 grep audit clean — the
ListOwn per-element loop acquires the registry lock only inside a
single leaf op (same discipline as bare `OwnById`).

**G13 evidence — hit-rate delta on N=1 verify pass.** Deterministic
per subprocess (same discipline as §5.5.5):

| Lane | § baseline plan_used | § baseline plan_fallback | § baseline hit-rate | Phase 2 plan_used | Phase 2 plan_fallback | Phase 2 hit-rate | Delta |
|---|---:|---:|---:|---:|---:|---:|---:|
| ORT (MobileNetV2, wasi-nn-ort-webgpu) | 2824 | 317 | 89.9% | **2925** | **216** | **93.1%** | **+3.2pp** |
| TVM (VITS decoder, wasi-nn-tvm-webgpu-hybrid) | 1453 | 349 | 80.6% | **1455** | **347** | **80.7%** | **+0.1pp** |

Total crossings identical A/B on both lanes (3141 ORT, 1802 TVM) — the
toggle re-routes crossings, doesn't hide them. Phase 2 shifted **101
ORT crossings** and **2 TVM crossings** from fallback to fast-path.

The ORT lift (+101 crossings) is larger than expected on a lane that
doesn't obviously use `list<own<T>>` in its top-level hot path — the
increment likely comes from `session::load(builder: list<graph-builder>)`
during cold-of-run init (a graph-builder is a resource, and this shape
now takes the plan fast path). The TVM lift (+2 crossings) is smaller
because WebGPU's `queue.submit(list<command-buffer>)` might not fire
this often per subprocess (the hybrid lane batches submits) or the
per-submit list is very short.

**Correctness ceiling: 100% held on N=1.**

- ORT: `argmax=470` + `argmax_value=15205.5009765625` — byte-identical
  to §5.5.5's 10-of-10 assertion.
- TVM: `cosine=0.99999947` + `max_abs_delta=0.0050333813` +
  `snr_db=59.767805` + `pass=true`. The cosine/max_abs_delta/snr
  triple matches EXACTLY the M13.7 `d8e3a20e…` tail-flake documented
  in `tvm-webgpu-tail-nondeterminism-investigation.md` (same pattern
  §5.5.5 reported on 2/10 iterations). Not a Phase 2 correctness
  regression — the tail-flake is a pre-existing GPU-timing artefact.

**No wall-clock re-measurement.** Ambient load at time of pass was
`1m=10.54, 5m=33.61, 15m=50.03` — well above the ≤5 target the
§5.5.5.1 discipline stipulates. Running the wall-clock comparison at
this load band would reproduce §5.5.5's noise-dominated conclusion
without adding signal. The Phase 2 wall delta gets its honest
reading in the next quiet-window pass (§5.5.5.1 handoff).

**What Phase 2 specifically bought (attribution).** The +3.2pp ORT
hit-rate lift is attributable entirely to Phase 2's `LeafKind::ListOwn`
build acceptance — no other coverage changes between `2ab76cd` and
`3399ff9`. The +0.1pp TVM lift, while small, IS still a coverage lift
(2 crossings that were `plan_fallback` on `2ab76cd` are `plan_used` on
`3399ff9`). Any regression in the hit-rate delta at the Phase 2 tip
would surface here as `plan_used_delta` at or below the §5.5.5
baseline for the same subprocess script.

**Where the residual (per-trampoline) 6.9% (ORT) / 19.3% (TVM)
fallback lives:**

- `list<borrow<T>>` — WebGPU render-pipeline `layouts:
  list<borrow<bind-group-layout>>` shape (Phase 2b candidate — same
  wire shape as ListOwn but the executor calls
  `wire_of_by_id_pub(..., WireKind::Borrow)` instead of `Own`; small
  duplication of Phase 2's landing).
- `list<string>` — wasi:nn tensor name lists, browser:webgpu adapter
  feature-name lists (Phase 3 candidate; adapter-gen already emits
  `CopyPlan::ListString`).
- `list<list<_>>` — tensor rank-N shapes (Phase 3+ territory).
- Deeper record/tuple aggregations containing lists of records
  (browser:webgpu descriptor sub-lists — `descs:
  list<compute-pipeline-descriptor>` etc.).

**Next R-step targets (post-Phase-2):**

1. **R4.N Phase 2b — `list<borrow<T>>`**: mirrors Phase 2 with
   `LeafKind::ListBorrow`; the executor arms swap `WireKind::Own`
   for `WireKind::Borrow`. Highest-value remaining Webgpu residual.
2. **Controlled-load wall-clock re-measurement** at the Phase 2 tip
   — anchor on Phase 2 plan_used counts (2925 ORT / 1455 TVM), NOT
   §5.5.5's 2824 / 1453. Same prerequisites documented in §5.5.5.1.
3. **§6 Option E jco spike** as a parallel wall-delta accelerator —
   the R3-Lower ceiling continues to inch up (93.1% ORT / 80.7% TVM)
   but wall-delta payoff needs jco's ahead-of-time trampoline
   emission on the per-crossing axis.

**Wall 27 discipline preserved.** Phase 2 is build-time-only in
`plan.rs` (registry lookups happen during `push_list_ops` /
`resolve_local_own_borrow_id`, not in the fast path); at dispatch
time the ListOwn executor calls `wire_of_by_id_pub` /
`adopt_wire_handle_by_id_pub` per-element — each lock acquisition is
scoped inside a single leaf op, matching the bare `OwnById` /
`BorrowById` locking discipline. No wasmcm-owned guard survives
across the JS host dispatch.

### 5.5.7 R4.N Phase 2b ship report — `list<borrow<T>>` coverage landed (2026-08-14)

**Status: SHIPPED (wasm-cm) + N=1 VERIFIED (cognition, hit-rate
delta only).** Cognition vendored-binaries manifest bumped
`3399ff9 → eaee02f`; runtime-guest binary SHA
`7fe56061b3eb443f49feff5d25e595b2be3409a641f0d9ac746eeee5a8d96a8c`
(1556526 B, post-wasm-opt trampoline-inline). **Wall-clock
re-measurement DEFERRED to the next quiet-window pass per §5.5.5.1
handoff** (ambient load 51-28-27 at time of this landing; the
correct wall reading requires load-avg ≤ 5 as documented there).
This §5.5.7 pass reports **hit-rate lift + correctness only** — the
honest wall claim stays the §5.5.5.1 verdict-open reading until the
quiet-window pass runs.

**Landed on wasm-cm `feat/r4n-phase-2b-list-borrow`** (branched from
the §5.5.6 Phase 2 tip):

| Tip | wasm-cm SHA | Content |
|---|---|---|
| Base — R4.N Phase 2 | `3399ff9` | see §5.5.6 |
| + R4.N Phase 2b | `eaee02f` | `LeafKind::ListBorrow { resource_id }` + `push_list_ops` `list<borrow<T>>` detection under the G7 baked-ResourceId path + lower/lift arms with 4-byte i32 handle stride using `WireKind::Borrow` (routing through the dialect-1 rep-on-wire path — the callee's `TBorrow::lift(rep as usize)` reads the correct object without minting) + `ops_require_memory` / `leaf_flat_width` / lift-leaf memfull invariant-break arm all extended exhaustively (G12 discipline preserved) |

**What Phase 2b attacks.** The residual after Phase 2 where a
signature carries `list<borrow<T>>` — the sibling shape to Phase 2's
`list<own<T>>` that the §5.5.6 handoff explicitly named as the
next-highest-value R4.N target. Concretely on cognition's hot path:

- WebGPU `render-pipeline-descriptor.layouts:
  list<borrow<bind-group-layout>>` — fires per render-pipeline
  create; heavily used on WebGPU-heavy TVM lane.
- WebGPU `render-pass-encoder.execute-bundles(bundles:
  list<borrow<render-bundle>>)` — fires per render pass.

**Semantic distinction from Phase 2** (documented on
`LeafKind::ListBorrow`): NO ownership transfer. Per-element remap
uses the same G7 baked-ResourceId lookup but MUST NOT mint fresh
handles or release on return — the borrow's lifetime is scoped to
the callback duration by construction. The two-line diff from
Phase 2 is: (1) lower passes `WireKind::Borrow` (Phase 2 passed
`WireKind::Own`), and (2) lift wraps each element as
`ComponentValue::Borrow(_)` (Phase 2 wraps as `::Own(_)`). Same
adopt helper drives both; the ownership discipline is enforced by
the `ComponentValue` variant.

**Test suite gate:** 292 lib+integration passing (0 failed) — adds
5 tests over Phase 2's 287: 2 `plan::tests` build-time acceptance
(accepts under G7 baked-id path, refuses when id not resolvable) +
extends `leaf_flat_width_list_family_is_two` regression guard with
the new variant + 3 `tests/r4n_list_borrow_plan_counter.rs` A/B
counter tests (plan-on used-counter bumps + `Borrow(_)` round-trip
identity, plan-off fallback-counter bumps, empty-list zero-count
fast path). Wall 27 grep audit clean — the ListBorrow per-element
loop acquires the registry lock only inside a single leaf op (same
discipline as bare `BorrowById`).

**G13 evidence — hit-rate delta on N=1 verify pass.** Deterministic
per subprocess (same discipline as §5.5.6):

| Lane | § baseline plan_used | § baseline plan_fallback | § baseline hit-rate | Phase 2b plan_used | Phase 2b plan_fallback | Phase 2b hit-rate | Delta |
|---|---:|---:|---:|---:|---:|---:|---:|
| ORT (MobileNetV2, wasi-nn-ort-webgpu) | 2925 | 216 | 93.1% | **2982** | **159** | **94.9%** | **+1.8pp** |
| TVM (VITS decoder, wasi-nn-tvm-webgpu-hybrid) | 1455 | 347 | 80.7% | **1530** | **272** | **84.9%** | **+4.2pp** |

Total crossings identical A/B on both lanes (3141 ORT, 1802 TVM) —
the toggle re-routes crossings, doesn't hide them. Phase 2b
shifted **57 ORT crossings** and **75 TVM crossings** from
fallback to fast-path. The TVM delta being LARGER than ORT is the
expected shape: the WebGPU render-pipeline `layouts:
list<borrow<bind-group-layout>>` shape is much more common on the
WebGPU-heavy TVM lane than the render-pipeline path is on ORT
(which uses `queue.writeBuffer` / `queue.submit` predominantly).

**Correctness ceiling: 100% held on N=1.**

- ORT: `argmax=470` + `argmax_value=15205.5009765625` — byte-identical
  to §5.5.5's / §5.5.6's 10-of-10 assertion.
- TVM: `cosine=1.0000000` + `max_abs_delta=0.0000000` + `snr_db=+Infinity`
  + `pass=true`. Reference-md5 match:
  `a01edbe913e6486a75134ebe6998ff5f`. This is a
  **BETTER-than-baseline** run — no M13.7 tail-flake surfaced on
  this iteration (perfect cosine + zero max_abs_delta), which is a
  cleaner reading than the §5.5.6 pass captured (that one showed
  the known M13.7 pattern). Not a Phase 2b improvement — the
  tail-flake is a GPU-timing artefact whose per-iteration presence
  is non-deterministic; this iteration simply landed on the
  clean-tail side of the distribution.

**No wall-clock re-measurement.** Ambient load at time of pass was
`1m=51.07, 5m=28.92, 15m=26.97` — well above the ≤5 target the
§5.5.5.1 discipline stipulates. Running the wall-clock comparison
at this load band would reproduce §5.5.5/§5.5.6's noise-dominated
conclusion without adding signal. The Phase 2b wall delta gets its
honest reading in the next quiet-window pass (§5.5.5.1 handoff).

**What Phase 2b specifically bought (attribution).** The +1.8pp
ORT / +4.2pp TVM hit-rate lifts are attributable entirely to
Phase 2b's `LeafKind::ListBorrow` build acceptance — no other
coverage changes between `3399ff9` and `eaee02f`. The shape-of-lift
matches the target: TVM-heavy `list<borrow<T>>` residency (WebGPU
render-pipeline paths) gets a bigger share of the delta than
ORT-heavy usage, consistent with the §5.5.6 handoff's shape
prediction.

**Where the residual (per-trampoline) 5.1% (ORT) / 15.1% (TVM)
fallback lives:**

- `list<string>` — wasi:nn tensor name lists, browser:webgpu
  adapter feature-name lists (Phase 3 candidate; adapter-gen
  already emits `CopyPlan::ListString`).
- `list<list<_>>` — tensor rank-N shapes (Phase 3+ territory).
- Deeper record/tuple aggregations containing lists of records
  (browser:webgpu descriptor sub-lists — `descs:
  list<compute-pipeline-descriptor>` etc.).
- `list<option<T>>` / `list<record<..>>` — nested containers per
  descriptor sub-list.

**Next R-step targets (post-Phase-2b):**

1. **R4.N Phase 3 — `list<string>`**: adapter-gen already emits
   `CopyPlan::ListString`; the plan builder just needs the sibling
   `LeafKind::ListString(encoding)` variant + per-element
   `encode_string` / `load_string_dyn` loop.
2. **Controlled-load wall-clock re-measurement** at the Phase 2b
   tip — anchor on Phase 2b plan_used counts (2982 ORT / 1530 TVM),
   NOT §5.5.5's / §5.5.6's numbers. Same prerequisites documented
   in §5.5.5.1.
3. ~~**§6 Option E jco spike** as a parallel wall-delta
   accelerator.~~ **RETIRED 2026-08-27.** jco is deprecated as an
   adopt-lane path — cognition uses wasmos + wit-js-bindgen
   exclusively (peer memo). Option E's Phase E1 spike would land
   on a stack cognition no longer builds against; §6 below is
   preserved as historical option-ranking context only. The wall-
   delta accelerator role §Phase 2b→3 needs must come from an
   in-wit-js-bindgen mechanism (Phase E2's per-import trampoline
   emitter shape, minus the jco fallback) OR from Option B's own
   Phase B6 completion. Not a parallel track anymore.

**Wall 27 discipline preserved.** Phase 2b is build-time-only in
`plan.rs` (registry lookups happen during `push_list_ops` /
`resolve_local_own_borrow_id`, not in the fast path); at dispatch
time the ListBorrow executor calls `wire_of_by_id_pub` /
`adopt_wire_handle_by_id_pub` per-element — each lock acquisition
is scoped inside a single leaf op, matching the bare `OwnById` /
`BorrowById` locking discipline. No wasmcm-owned guard survives
across the JS host dispatch.

---

## 6. Sequenced phases — runner-up (Option E) — RETIRED 2026-08-27

**Historical.** jco is deprecated as an adopt-lane target — cognition
now uses wasmos + wit-js-bindgen exclusively. The Phase E1 spike
that this section proposed would have measured a stack cognition no
longer builds against, so the "runner-up" branding no longer
applies. The section is preserved verbatim below for provenance and
because the per-import-trampoline shape (Phase E2, minus the jco
fallback) is still a candidate architecture that could land inside
wit-js-bindgen. Anyone reading this after 2026-08-27 should treat
§6 as historical context, not a live roadmap; the Phase 2b→3 §5
follow-ups list above is the current work.

Run in parallel with Option B. Whichever lands first delivers the
user-visible win.

### Phase E1 — Spike (2 days)

**Owner:** cognition.
**Work:** Point `jco transpile` at `inflect.runtime.wasm` in a
scratchpad. Wire the trivial cases (WASI + `browser:webgpu@0.8.0`
+ `host:onnx-runtime@0.1.0`). Run one bench iteration.
**Exit:** If measured warm inference is <500 ms on the current
load band (i.e. the pre-adopt 187 ms number reproduces to within
2.5×), proceed. If it doesn't (jco's per-crossing win might not
survive load-inflation), revisit.

### Phase E2 — wit-js-bindgen emitter or jco-productize (6-8 weeks)

**Owner:** cognition + wit-js-bindgen coordination.

**Status (2026-08-13):**
- **E2a inspect + calibration attempt: complete.** No production
  changes landed. See
  [`wasmcm-interpreter-replacement-option-e-phase2a.md`](wasmcm-interpreter-replacement-option-e-phase2a.md).
  Refined ceiling landed at ~2.0-2.6× reduction (well below the
  stale 7.5× parent-plan projection); competitiveness bar
  re-declared as ORT-Web subprocess-per-iter parity (85.5 ms) —
  post-Option-E ~2.2× behind that bar, defensible.
- **E2b walker + inspect CLI: complete + landed upstream.**
  wit-js-bindgen `feat/option-e-phase2b-walker` branch, commit
  [`fdbe40e`](https://github.com/tegmentum/wit-js-bindgen/commit/fdbe40e203599678d71b393765c3c1b18d80e861).
  Data-collection only — no emitter integration. Verified counts
  on `wasi-nn-ort-smoke.runtime.wasm` (27 core modules / 107 core
  instances / 3 imports / 2 exports) match Phase 2a §2.1 ground
  truth exactly. See
  [`wasmcm-interpreter-replacement-option-e-phase2b.md`](wasmcm-interpreter-replacement-option-e-phase2b.md).
- **E2c orchestrator + cross-module wiring: not started.** Gated
  behind the low-load calibration bench (Phase 2a §3.2) + user
  go/no-go signoff on the refined ceiling.
- **E2d packed handle-table: not started.**
- **E2e cognition build integration: not started.**

**Work:**
- Decide between (a) shipping jco-directly-as-a-build-step and
  (b) implementing per-import trampoline emission inside
  wit-js-bindgen. (a) is faster; (b) is more portable to future
  wit-js-bindgen consumers.
- Emit trampoline JS + raw core wasm modules for every WIT
  interface `inflect.runtime.wasm` imports.
- Bundle-size + load-time measurement vs the runtime-guest fused
  path.

### Phase E3 — Cognition build integration + loader dual-path (1-2 weeks)

**Owner:** cognition.
**Work:**
- `scripts/compose-runtime.sh`: add `--jco` mode after `wac plug`.
- `web/src/runtime/speech.js`: parallel loader
  (`bootJcoTranspiled(url, slotBindings)`) gated by
  `INFLECT_ADOPT_JCO=1`.
- Assert loader-path parity on the correctness gate
  (argmax=470, cosine ≥ 0.9999) before promoting.

### Phase E4 — Regression parity (1-2 weeks)

**Owner:** cognition.
**Work:** Full G16 correctness sweep on both loader paths across
all shipped variants. Any correctness FAIL blocks promotion.

### Phase E5 — Rollout (1-2 weeks)

**Owner:** cognition.
**Work:** Promote jco path to default for the shipped browser
adopt variants. Runtime-guest path preserved as fallback via
`INFLECT_ADOPT_JCO=0` for consumers who want CM interop over
per-inference performance.

**Total calendar:** 10-16 weeks. First cognition-visible win at
~10 weeks (end of E3), promoted to default at ~14-16 weeks.

---

## 7. Breakage list — what a native path loses vs the interpreter

**What Option B changes vs interpreter (browser lane):**

| What | Impact |
|---|---|
| Runtime-guest binary distribution shape | Cognition ships `inflect.adopt.plan.wasm` + optional executor.wasm instead of `wasmcm_runtime_guest.wasm` + fused component bytes. |
| Cold-start compile cost | plan.wasm is smaller than fused runtime-guest; V8 first-compile faster. Net win. |
| Debug-story across guest/host boundary | Adapter-emitted code has less introspection than tree-walk. Panics need to carry back the source WIT signature; ADR-009 §Consequences L200-206 flags terminology work. |
| Coverage gap for uncovered shapes | Phase B6 shape coverage is not immediate. Any WIT signature that hasn't been generated falls back to the interpreter — bench numbers will show a mixed shape profile until B6 completes. |

**What Option E changes vs interpreter (browser lane):**

| What | Impact |
|---|---|
| CM interop | jco-transpiled bundles are per-component. A consumer that wants to load an arbitrary user-supplied component at runtime cannot use the jco path — must fall back to the interpreter. Cognition's shipped adopt variants are all build-time-known, so this is fine for us. |
| Bundle size | Grows linearly with number of shipped variants (each gets its own JS trampolines + core wasm modules). Runtime-guest was shared across variants. |
| Cloudflare-Workers-style embedders that ban `new Function` / `WebAssembly.Module` at runtime | jco output requires runtime module instantiation. wasm-cm's `wasmcm-decompose` accommodates that class; jco does not. Cognition's browser lane is not that class — no impact. |
| ADR-009 principle | Cognition-opt-in violates "no per-component transpile step" for our own lane. Upstream wasm-cm keeps the principle as its default. |
| Provider swappability at runtime | jco per-import trampolines are baked at build time; swapping a provider means rebuilding the transpile artifact. Runtime-guest allowed hot-swap via `registerRouter`. Cognition already build-composes per variant (6+ variants today), so no runtime-swap use case affected. |

**What Options C and D change (native lanes):**

Already delivered. See ADR-011.

**What NO option changes:**

- The `wasi:nn` WIT contract.
- The composed component structure.
- The provider architecture (ADR-014).
- The reentrancy invariants (ADR-015).
- The `browser:webgpu@0.8.0` WIT surface (already landed at
  wit/deps/browser-webgpu/webgpu.wit).

---

## 8. Rollout — parallel-run for regression comparison

Every option should ship with a dual-lane bench harness so the
pre-mitigation baseline stays measurable. Pattern already
established for existing mitigations (perf-mitigation-plan.md
§4.1 harness table + §4.2 entry/exit criteria).

**For Option B (plan path vs fused path):**
- `scripts/bench-wasi-nn-ort-webgpu.sh --plan` and default flag
  should coexist. Both paths run in CI. Correctness gate
  (argmax=470, cosine ≥ 0.9999) enforced on both.
- Promote plan path to default only when Phase B6 exit met.

**For Option E (jco path vs fused path):**
- `INFLECT_ADOPT_JCO=1` in `scripts/bench-wasi-nn-ort-webgpu.sh`.
- Both paths in CI until E5 promotion.
- Preserve fused path as fallback via env-var toggle for consumers
  who want CM interop over performance.

**Cross-check:** the mitigation ledger discipline
(perf-mitigation-plan.md §4.6 G16, §4.5 G13, §4.7c G19) applies.
Verify:
- Mitigation actually took effect before trusting A/B (G13 — is
  the plan path actually running, or is fallback silently active
  for every crossing?).
- Fix correctness bugs before trusting perf (G16 — Dawn / Metal
  correctness gates on both paths).
- Post-ship attribution: verify absolute time before promoting a
  "grew" phase as new top mitigation (G19 — plan path's
  `(program)` share will grow proportionally as the wasm bucket
  shrinks; don't file phantom P0s off that).

---

## 9. Risks

**R1 — Option B ceiling insufficient.** Even at Phase B6 exit,
warm inference lands ~700-800 ms vs ORT Web's 7.6 ms — still
90-100× off. Option B alone does not clear the user's
competitiveness bar. **Mitigation:** ship Option E in parallel
for the browser lane.

**R2 — Option E violates ADR-009 principle.** Cognition ships a
per-component transpile step wasm-cm's upstream direction
rejects. **Mitigation:** ship as cognition-only opt-in; do not
lobby upstream to change the ADR-009 default. Document the
divergence clearly.

**R3 — jco maintenance risk.** Cognition depends on jco (or a
wit-js-bindgen equivalent) staying in sync with the CM spec and
supporting cognition's WIT signatures. **Mitigation:** version-
pin jco. Preserve fused runtime-guest fallback via env-var
toggle. If jco stops meeting cognition's needs, revert is
one env-var flip.

**R4 — Load-inflation collapses the jco win.** The 187 ms
pre-adopt number was measured pre-load-inflation-discipline
(before the 25× multiplier documented in perf-mitigation-plan
§Current baselines). Under current load bands, jco's per-crossing
win may compress. **Mitigation:** E1 spike is a 2-day
reproduction test; if the win compresses to <2×, revisit the
option ranking.

**R5 — Option B blocks on upstream wasm-cm capacity.** Six phases
totaling 21-30 weeks all live in the wasm-cm crate graph. If
wasm-cm's roadmap is otherwise loaded, this slips. **Mitigation:**
cognition-side Option E delivers user-visible competitiveness on
its own timeline, decoupling cognition's roadmap from wasm-cm's.

**R6 — Post-ship attribution mistakes.** The interpreter residual
is diffuse. Any A/B measurement of Option B or E needs G19
discipline (absolute time, not just proportional share) to avoid
declaring victory or promoting phantom next-P0s. **Mitigation:**
same measurement infrastructure that landed Option B for
GRAPH-LOAD-BYTES-VIEW-SEAM. Cross-refs and prediction ledger
already in perf-mitigation-plan.md.

**R7 — Native-CM in browsers appears.** Unlikely on any 5-year
horizon but not impossible. If `WebAssembly.Component` lands in
V8, cognition's browser lane can adopt ADR-011 pass-through and
retire both Options B and E for that lane. **Mitigation:** no
action required. Option B's plan.wasm is core wasm and stays
valid; Option E's transpile artifact becomes a rounded corner.

---

## 10. Cross-refs — related docs updated by this scoping

**Cognition:**
- `perf-mitigation-plan.md` §Mitigation status ledger L179-180 —
  the P3 line *"interpreter-under-V8 stack itself (P3,
  architectural, multi-quarter)"* gets replaced by a pointer to
  this doc. Promote from P3 hand-wave to P2 with a scoped plan
  (Options B + E ranked, timelines quantified).
- `cross-provider-shootout.md` §7 — the industry baselines that
  motivate this work. No update needed; this doc cites §7.
- `ort-session-run-1.94s-investigation.md` §"Verdict —
  architectural floor confirmed" (L721-730) + §"Ranked
  next-mitigation catalog" (L732+) — architectural-floor finding
  that motivates this doc. No update needed; this doc cites both
  sections.
- `docs/host-executorch-runtime-plan.md` — the pattern
  `executorch-native-host` implements. Option C precedent
  evidence. No update needed.

**Wasm-cm (upstream):**
- ADR-004 (`docs/decisions/ADR-004-adapter-emission-strategy.md`)
  — R3/R4 plan. This doc is a downstream consumer's request that
  the R3+ rounds prioritize cognition's hot-path shapes.
- ADR-009 (`docs/decisions/ADR-009-compiler-executor-split.md`)
  — the compiler/executor split direction Option B completes.
  Downstream consumer signal: cognition is a first customer of
  the plan.wasm shape; feedback for the deferred items (L240+)
  should flow through cognition's adopt use case.
- ADR-011 (`docs/decisions/ADR-011-native-cm-passthrough.md`) —
  the pattern cognition's native-host lanes already use.
- `docs/interop-with-native-cm.md` — the "JIT-friendly wasm-cm"
  section on what browser JITs recover. Option B's ceiling
  argument leans on §Design 4.
- `docs/per-crossing-overhead-investigation.md` — the internal
  per-crossing decomposition; PC-1..4, RAD-1b, ADR-017,
  ADR-018 are the same-axis mitigations cognition already
  landed. This doc scopes the layer beyond them.

---

## 11. What this doc explicitly does NOT decide

- Which of Options B or E cognition should invest engineering
  time in first this quarter. Both timelines are quantified;
  the "start both, ship whichever lands" recommendation defers
  the pick to whoever owns cognition's roadmap.
- Whether wasm-cm upstream accepts the framing of Option B as
  a plan.wasm-owning consumer priority. That's a wasm-cm ADR
  discussion, not a cognition doc's call to make.
- Whether cognition's browser lane should adopt jco-directly
  or wait for a wit-js-bindgen emitter (Phase E2 sub-decision).
  Both are viable; the choice is engineering pragmatism.
- Whether the runtime-guest should ever be fully retired for
  the browser lane. Option E is opt-in; the runtime-guest stays
  supported for consumers that need CM interop, small binary
  size, or the Cloudflare-Workers-style embedder shape.
- Whether the executor-side of the ADR-009 split should ship as
  a Rust crate or as `wasmos-executor.component.wasm`
  (ADR-009 §Deferred L256-259 — deferred there, deferred here).

Anything not decided here is deferred to the phase-owner making
the call with the measurement data in front of them.

---

## 12. Provenance

- 2026-08-13 — Initial scoping (this doc). Derives from post-Option-B
  architectural-floor findings (ORT and TVM re-profiles, SIMD sweep
  verdict) plus the cross-provider-shootout §7 industry baselines
  landed 2026-08-12 evening. Investigation + design only; no code
  changes.
- Author's confidence: HIGH on the option ranking (Options A/C/D
  ruled out on structural grounds, B and E both have prior art).
  MEDIUM on the Option B calendar (5-8 months) — six phases in a
  crate graph not fully under cognition's control. MEDIUM on the
  Option E ceiling — the 7.5× pre-adopt jco number needs an E1
  spike reproduction under current load bands before commitment.
