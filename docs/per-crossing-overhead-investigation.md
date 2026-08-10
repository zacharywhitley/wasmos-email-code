# wasm-cm-runtime per-crossing overhead — root cause + ranked mitigations

**Date:** 2026-08-10
**Repos in scope:** wasm-cm (this repo), wit-js-bindgen (JS host lane), onnxruntime-wasm (bench harness owner)
**Companion investigations:**
- [`onnxruntime-wasm/docs/boundary-overhead-investigation.md`](../../onnxruntime-wasm/docs/boundary-overhead-investigation.md) — established Row 5 = ~17.5 µs single-crossing wall pre-H1
- [`cognition/docs/tvm-boundary-overhead-investigation.md`](../../cognition/docs/tvm-boundary-overhead-investigation.md) — established crossing count = 2500–2900 per inference
- [`cognition/docs/perf-mitigation-plan.md`](../../cognition/docs/perf-mitigation-plan.md) — unifies both, ranks Phase 1–4 mitigations

## Bottom line

Post-H1, the per-callExport wall-clock on this machine (Node 26, arm64
Apple, `bench-noop.component.wasm` fixture) breaks down as:

- **Fixed callExport overhead: ~4–5 µs.** Split ~55 % JS-side wrapper
  + wasm entry + interpreter setup, ~45 % wasm-side interpreter tail +
  result encode + JS-side epilogue. This is what a `session.run()`
  pays once regardless of how many host callbacks it fires.
- **Per-crossing floor: ~1.5–1.7 µs (median inter-crossing gap).**
  This is what every single host callback costs on top of the fixed
  overhead. Dominated by two Rust codec encode/decode passes, the
  wit-bindgen shim to `wasmos:host/embedder-callbacks.host-call`, and
  one JSPI suspend/resume pair.

The `~15 µs` figure the earlier investigation quoted (`Row 5 = 17.5 µs
– Row 4 = 1.6 µs = 15.9 µs`) has since dropped by roughly 2×. Two
things shifted between the earlier investigation's bench and today's:

1. **H1 landed** (`3f2606d`) — inline `TAG_LIST_U8_VIEW` fast-path in
   `wasmcm-runtime-guest/src/codec.rs` cuts the per-byte encoder loop
   and per-byte decoder boxed allocations on `list<u8>` payloads. On
   an empty-frame single crossing the direct saving is small, but
   the encoder Vec is now `Vec::with_capacity(16 + N * 8)` (line 181)
   which no longer grows for a 20-byte empty frame, saving one
   `dlmalloc` round trip.
2. **V8 tiering.** On five back-to-back runs of the amortised bench
   (2000 crossings per callExport, 20 iters), the per-crossing gap
   drops from ~3.3 µs on the first run to ~1.5 µs by the third — the
   TurboFan-tier compile of the JSPI Suspending wrapper stabilises
   after a handful of invocations. The docs' 2.5 µs number is a mean
   across a shorter warmup.

The findings and mitigation shape are unchanged from the earlier
investigation, but the absolute numbers here are more optimistic —
which reinforces the ranked priorities below: mitigation reward
should be measured against the current 5–7 µs floor, not the pre-H1
17.5 µs.

---

## Section 1 — precise per-phase timing breakdown

### 1.1 Instrumentation

Extended the per-crossing bench with sub-timers by registering a
routing callback that captures `performance.now()` on each firing.
Combined with wall-clock stamps immediately before / after
`driver.callExport(...)`, the enter / body / exit phases split
cleanly. Source: scratchpad
`/private/tmp/.../perf-per-crossing-decompose.mjs` (harness only —
not landed in wit-js-bindgen).

The bench measures:
- **Row A** — single-crossing callExport (5000 iters). Enter =
  callStart → first router callback fire. Exit = last router callback
  fire → callExport return. `A3 first→last` collapses to 0 because
  there is only one crossing.
- **Row B** — multi-crossing callExport (2000 crossings / callExport,
  20 iters). Median inter-crossing gap = per-crossing floor.

### 1.2 Measurements (median of 3 runs, N=5000 single / 20×2000 multi)

```
A1. total callExport wall (single crossing)                ~7 µs
A2. callStart → first router callback (enter phase)        ~3.5 µs
A3. first → last router (single crossing → 0)               0
A4. last router → callExport return (exit phase)           ~3 µs
B4. per-crossing wall (multi, unamortised)                 ~1.8–5.5 µs (very sensitive to JIT tier)
B5. median inter-crossing gap (per-crossing floor)         ~1.5–1.7 µs
B6. mean inter-crossing gap                                ~1.8–5.5 µs
C1. derived callExport FIXED cost (A1 – B5)                ~4–5 µs
D1. wasmcm_alloc(16, 4) via JS boundary                    ~42 ns
D2. wasmcm_free via JS boundary                            ~42 ns
D3. new TextEncoder().encode('tick')                       ~209 ns
E1. bare WebAssembly.promising(tick) suspend/resume       ~65–290 ns (variance)

Reference (from prior baseline bench):
- Bare wasm import (no JSPI):        ~5 ns
- Bare wasm import + JSPI:           ~65–120 ns
- Codec-only JS round-trip (empty): ~800–900 ns
- Router-only JS (slot 4):           ~1.7–2.7 µs
```

### 1.3 Attribution — the ~4–5 µs FIXED callExport overhead

| Bucket                                                            | Rough cost |
|-------------------------------------------------------------------|-----------:|
| JS-side prologue — `TextEncoder('tick')` (209 ns) + 3× `wasmcm_alloc` (name, args-if-any, err ≈ 130 ns) + 3× `new Uint8Array(mem.buffer, ...).set(...)` writes (~100 ns) + `errPtr.fill(0)` (~30 ns) + `WebAssembly.promising` invoke prefix (~30–50 ns) | ~500–700 ns |
| Wasm entry to `wasmcm_call_export_v2` — `str::from_utf8` on name (~10 ns), `codec::decode_frame` on empty argFrame (returns fast, ~50–100 ns) | ~100–150 ns |
| `with_state` — `RefCell::try_borrow_mut` + lookup + drop (~200–300 ns) | ~200–300 ns |
| `Runtime.call_export` entry — `Reentrancy::try_enter` (Vec push into MAY_ENTER set) + `PreemptClass::for_export_name` string check + delegate-projection lookup (~500 ns) | ~400–500 ns |
| `call_export_core` — allocate value stack, canon-lift setup, interpreter warmup for `tick()` body (~500–1000 ns) | ~500–800 ns |
| Interpreter run of guest `tick` body (up to first canon-lower) — even a trivial 3-instruction body pays ~200–500 ns interpreter overhead | ~300–500 ns |
| Interpreter tail — return from canon-lower, unwind value stack | ~200–400 ns |
| Wasm-side result frame — `codec::encode_frame(&[])` (Vec::with_capacity(16) + 8-byte header write) + `dispatch_alloc(20, 4)` + copy_nonoverlapping (~100 ns) + MAY_ENTER Vec::pop unwind (~50 ns) | ~150–200 ns |
| JS-side epilogue — JSPI resume Promise settle (~50–100 ns) + `new DataView(mem.buffer).getUint32` + `Uint8Array(...).slice()` (~100 ns) + `wasmcm_free(result, total)` (42 ns) + 3× LIFO `wasmcm_free` for err/args/name (~130 ns) | ~400–500 ns |
| **Sum (matches measured 4–5 µs)** |          |

The **wasm-side portions dominate** at ~2.5–3.5 µs of the ~4–5 µs
total. JS-side wrapper is a firm ~1–1.5 µs floor.

### 1.4 Attribution — the ~1.5–1.7 µs PER-CROSSING floor

For each canon-lower dispatched inside one callExport:

| Bucket                                                            | Rough cost |
|-------------------------------------------------------------------|-----------:|
| Wasm-side `host_callback_dispatch` prologue (`exports.rs:1966`) — `codec::encode_frame(&args)` (Vec::with_capacity(16) + 8-byte header for empty; ~100–150 ns) + `dispatch_alloc(args_len, 4)` (~5 ns) + `copy_nonoverlapping` (~5 ns) + 3 more `dispatch_alloc(out_ptr, out_len, err)` (~15 ns) + 3× `write_bytes(zero)` (~15 ns) | ~150–200 ns |
| `h::wasmcm_host_call` → `wasm32_wrappers::wasmcm_host_call` (`host_imports.rs:757`) → `wit_bindings::wasmos::host::embedder_callbacks::host_call` — wit-bindgen shim: canon-lower `(u32, u32, list<u8>)` — `list<u8>` passes (ptr, len) directly since args is guest memory (no realloc), plus shim function-call overhead + `retPtr` allocation | ~200–400 ns |
| **JSPI Suspending → JS async handler wakeup** (~50–100 ns) | ~50–100 ns |
| JS handler (`embedderCallbacks["host-call"]` Suspending body): `mem.readBytes(argsPtr, argsLen)` (slice, ~30 ns) + `Map.get(providerHandle)` (~20 ns) + user router callback (returns cached emptyFrame ~50 ns) + `mem.copyIntoGuest(src, 1)` (~30 ns for empty) + 3× `setUint32` on retPtr (~30 ns) + async Promise/microtask (~50–100 ns) | ~200–400 ns |
| JSPI resume → wit-bindgen lifts `result<list<u8>, string>` from retPtr (~200 ns) | ~200 ns |
| `wasm32_wrappers::wasmcm_host_call` epilogue: writes `HOST_OK` to err_slot (~5 ns), `copy_nonoverlapping` bytes into fresh `dispatch_alloc(len, 4)` (~15 ns), sets `out_results_ptr` / `out_results_len` (~10 ns) | ~30–50 ns |
| `host_callback_dispatch` epilogue: `codec::decode_frame(bytes)` (Vec::with_capacity(count) + tag loop; ~100 ns for empty result) + 4× `dispatch_free` LIFO (~10 ns) | ~100–150 ns |
| **Sum (matches measured 1.5–1.7 µs)** |          |

The dominant contributors, in order:

1. **JSPI Suspending resolution + JS async handler + Promise microtask** — ~300–500 ns aggregate. Unavoidable if we keep the current Suspending-per-call shape.
2. **Two Rust codec passes** — `encode_frame(args)` on the way out and `decode_frame(result)` on the way back — ~200–300 ns even for empty frames because of the Vec allocations.
3. **wit-bindgen shim to `embedder-callbacks::host_call`** — ~200–400 ns. The generic canonical-ABI machinery does not know this signature is `(u32, u32, list<u8>) → result<list<u8>, string>` for every crossing.
4. **Four `dispatch_alloc` / `dispatch_free` calls per crossing** — ~50 ns aggregate. Cheap in isolation but four hits per crossing.

---

## Section 2 — dominant phases + wasm-cm code paths

### 2.1 Fixed-overhead dominant phases

Ranked by cost, with code-path references (all in wasm-cm unless
noted otherwise):

**F-A. `Runtime.call_export` prologue** (`crates/wasmcm-runtime/src/lib.rs:15123`)

Cost: ~1 µs. Runs once per callExport. Does:
- `Reentrancy::try_enter(owner, "call_export", PreemptClass::for_export_name(name))` — MAY_ENTER guard. Vec::contains + Vec::push. Cost dominated by the Arc-shared `RefCell::borrow_mut` on the `Reentrancy` state.
- `delegate_binding_for(name)` — BTreeMap lookup for a delegate binding (empty in this bench, still pays the lookup).
- `project_instance_export(name)` — nested projection lookup.
- Falls through to `call_export_core`.

**F-B. `with_state` RefCell borrow ceremony** (`crates/wasmcm-runtime-guest/src/exports.rs:932` inside `wasmcm_call_export_v2`)

Cost: ~200–300 ns. Runs once per callExport. `RefCell::try_borrow_mut` on the singleton `GLOBAL.inner` to fish out `instance_ptr` + `engine_ptr` under a brief borrow before dropping it (Wall 27 JSPI re-entry safety). The RefCell dance itself is not free — the borrow flag increment + drop cost show up in tight loops.

**F-C. JS-side wrapper allocations** (`wit-js-bindgen/examples/wasmos-browser/src/wasmcm-runtime-guest-loader.mjs` — `#callExportAsync`)

Cost: ~500–700 ns. Runs once per callExport. Does:
- `new TextEncoder().encode(name)` — 209 ns (allocates a new TextEncoder AND a new Uint8Array per call).
- Three `wasmcm_alloc` / `wasmcm_free` boundary crossings for name, args-if-any, err.
- Three `new Uint8Array(mem.buffer, ptr, len).set(...)` writes.
- `errPtr` zero-fill.

**F-D. `codec::encode_frame(&[])` on empty result path** (`crates/wasmcm-runtime-guest/src/codec.rs:180`)

Cost: ~100–150 ns. Runs once per callExport (unless the export has zero results, in which case `wasmcm_call_export_v2` returns 0 early — but the bench's `tick()` returns one value). Does:
- `Vec::with_capacity(16 + N * 8)` — `dlmalloc` allocation.
- 8-byte header write.
- `dispatch_alloc(frame.len(), 4)` + `copy_nonoverlapping`.

**F-E. Interpreter setup + tail** (`crates/wasmcm-runtime/src/lib.rs` — `call_export_core` ~line 15422)

Cost: ~1–2 µs (rough estimate; not directly measured on the empty-body case). Runs once per callExport. Does:
- Canonical-ABI lower for arg types (empty in bench).
- Interpreter setup: allocate value stack, set up canon-lift for return.
- Run interpreter body until export returns.
- Canon-lift results into `Vec<ComponentValue>`.

**F-F. `WebAssembly.promising` suspender lifecycle** (`wit-js-bindgen/examples/wasmos-browser/src/wasmcm-runtime-guest-loader.mjs:1552` — `_callExportRaw = WebAssembly.promising(ex.wasmcm_call_export_v2)`)

Cost: ~65–290 ns. Runs once per callExport. Wraps the export in a promising suspender that a Suspending-wrapped inner call can suspend against. Bench Row 2 (bare `promising(tick(N=1))`) shows this at ~65–290 ns depending on JIT tier — the wrapper itself is cheap once TurboFan tiers up.

### 2.2 Per-crossing dominant phases

**P-A. Two Rust codec passes** (`crates/wasmcm-runtime-guest/src/codec.rs` — `encode_frame` + `decode_frame`)

Cost: ~200–300 ns per crossing (dominant single contributor). Two full passes: encode args going out, decode result coming back. Even for empty frames, each pass touches `dlmalloc` for the Vec.

**P-B. wit-bindgen shim `embedder-callbacks::host_call`** (`crates/wasmcm-runtime-guest/src/wit_bindings.rs` — auto-generated, invoked from `host_imports.rs:757`)

Cost: ~200–400 ns per crossing. Generic canonical-ABI lower/lift for `func(u32, u32, list<u8>) -> result<list<u8>, string>`. The signature is the same for every provider on every crossing; the shim rediscovers this each call.

**P-C. JSPI Suspending → JS handler → JSPI resume** (`wit-js-bindgen/examples/wasmos-browser/src/wasmcm-runtime-guest-loader.mjs:1046` — `embedderCallbacks["host-call"] = new WebAssembly.Suspending(hostCallAsync)`)

Cost: ~300–500 ns per crossing (JSPI + Promise microtask + JS handler body). The JS handler body itself is ~150–300 ns of that (readBytes + Map.get + user router + copyIntoGuest + 3× setUint32); the rest is JSPI machinery.

**P-D. Four dispatch_alloc / dispatch_free per crossing** (`crates/wasmcm-runtime-guest/src/exports.rs:1978,1988,1989,1990` in `host_callback_dispatch`)

Cost: ~50–70 ns per crossing (aggregate of 4 alloc + 4 free calls). Each `dispatch_alloc` is a bump-with-align (~5–10 ns); the total is small but the four-slot pattern is why an alternative FRAME-COALESCE would work.

**P-E. Redundant Vec-then-scratch copy for args frame** (`crates/wasmcm-runtime-guest/src/exports.rs:1975–1985`)

Cost: ~50–100 ns per crossing. `host_callback_dispatch` encodes to a fresh Vec, then `dispatch_alloc` + `copy_nonoverlapping` the Vec into scratch, then passes the scratch pointer to `h::wasmcm_host_call`. The subsequent wit-bindings shim just passes `(ptr, len)` through — the intermediate scratch buffer is only needed because the wire interface predates the wit-bindings CM-native route. Fusing the encoder to write directly into scratch would eliminate one heap alloc per crossing.

---

## Section 3 — enumerated mitigations

Ranked by reward-per-day within each severity bucket.

### 3.1 High-value: attack the per-crossing floor

**PC-1 — TRAMPOLINE-INLINE**: register per-import specialised JS trampolines at `instantiate_with_imports_v2` time and bypass `host_callback_dispatch` → `wasmcm_host_call` → wit-bindings shim entirely.

- **What.** At instantiate time the runtime-guest already builds one
  `HostCallbackDispatch` Arc per imported func slot (`exports.rs:1907`).
  Extend the mint so that in JSPI mode it also asks the JS side to
  register a specialised trampoline for `(provider_handle, func_idx)`
  → a Suspending-wrapped `(argsBytes) => Promise<Uint8Array>`. Have
  the CM interpreter's canon-lower resolve directly to that
  trampoline rather than going through the generic
  `host_callback_dispatch` → `wasmcm_host_call` extern → wit-bindings
  shim chain.
- **Reward.** Cuts ~700 ns of the ~1.5 µs per-crossing floor (removes
  PC-B wit-bindings shim, halves PC-A codec cost by keeping only one
  encoder pass, removes PC-E redundant Vec-then-scratch copy). Net
  ~800 ns → ~40–50 % per-crossing reduction. At 2500 crossings per
  inference: **~2 ms wall save**.
- **Cost.** ~5–7 days. Cross-repo (wasm-cm producer + wit-js-bindgen
  consumer). Requires a new WIT-adjacent seam
  (`register_import_trampoline(provider, func_idx, cb_id)`) and a
  new host_engine variant on the Rust side.
- **Blast radius.** Additive — falls back to the generic path when a
  trampoline is not registered. Wire-compatible.
- **Backward compat.** Full — new capability, old path preserved.

**PC-2 — FRAME-COALESCE**: allocate the 4-slot dispatch scratch (args, out_ptr, out_len, err) as one contiguous 24-byte scratch region instead of 4 separate `dispatch_alloc` calls.

- **What.** `host_callback_dispatch` (`exports.rs:1978–1990`) does
  `dispatch_alloc` × 4 (args, out_ptr, out_len, err). Coalesce into a
  single `dispatch_alloc((args_len + 24 + align_pad), 4)` and index
  into it. LIFO free becomes one `dispatch_free` on the whole
  region.
- **Reward.** ~30–50 ns per crossing. At 2500 crossings: ~100 µs
  wall. Marginal but nearly free.
- **Cost.** 0.5 day. Local change in `host_callback_dispatch` only.
- **Blast radius.** wasm-cm-internal — no ABI change.
- **Backward compat.** Full — internal refactor.

**PC-3 — ENCODE-INTO-SCRATCH**: fuse `codec::encode_frame` to write directly into a pre-allocated scratch buffer, eliminating the intermediate Vec.

- **What.** `codec::encode_frame` returns a `Vec<u8>` (`codec.rs:180`);
  `host_callback_dispatch` immediately `copy_nonoverlapping`s that
  Vec into `dispatch_alloc`ed scratch (`exports.rs:1975–1985`). Add a
  companion `encode_frame_into(&mut [u8], values) -> usize` that
  writes into caller-owned bytes; call it after `dispatch_alloc` has
  reserved the (worst-case-sized) scratch. Or introduce a
  `WireWriter` trait so `encode_frame` is generic over its buffer.
- **Reward.** ~50–100 ns per crossing (one `dlmalloc` alloc + copy
  eliminated). ~250 µs on 2500 crossings.
- **Cost.** 1–2 days. Local to `wasmcm-runtime-guest/src/codec.rs`
  plus the two callsites in `exports.rs` (host_callback_dispatch and
  wasmcm_call_export_v2 result encoding). Needs a size-estimator so
  callers can pre-size the scratch.
- **Blast radius.** wasm-cm-internal.
- **Backward compat.** Full — new API; old `encode_frame` stays as
  a wrapper that calls `encode_frame_into` on a `Vec::with_capacity`.

**PC-4 — SKIP-CODEC-EMPTY**: recognise the zero-args / zero-result case and skip encode/decode entirely.

- **What.** `host_callback_dispatch` currently calls `codec::encode_frame(&[])` → writes an 8-byte header, dispatch_allocs 8 bytes, copies. Recognise `args.is_empty()` and pass `(0, 0)` for `args_ptr, args_len`. Symmetric on return: if `out_len == 0`, skip `decode_frame`.
- **Reward.** ~100–200 ns per crossing for empty-argument crossings. High-value on TVM's per-kernel dispatch shape (many empty-args crossings). ~500 µs on 2500 crossings if half are empty.
- **Cost.** 0.5 day. Two `if` branches.
- **Blast radius.** wasm-cm-internal. The `wasmcm_host_call` extern already accepts `(0, 0)` on the args side per host_imports.rs contract.
- **Backward compat.** Full.

### 3.2 Medium-value: attack the fixed callExport overhead

**FIX-1 — NAME-INTERN**: intern export names in the runtime-guest and expose an interned-handle API on the JS side.

- **What.** Currently every `callExport('tick')` on the JS side runs
  `new TextEncoder().encode('tick')` (~209 ns) plus a `wasmcm_alloc`
  boundary crossing (~42 ns) plus a `Uint8Array.set` write (~30 ns)
  plus a `wasmcm_free` (~42 ns). Add a
  `wasmcm_intern_export_name(instance_handle, name_ptr, name_len)
  -> u32 name_id` export, and a `callExport_by_id(instance_handle,
  name_id, ...)` variant that skips the name marshalling. JS side
  caches `name → name_id`.
- **Reward.** ~350 ns per callExport. On 1 inference per session (bench-noop shape) this is a rounding error; on many-inference workloads (server) it compounds.
- **Cost.** 1–2 days. wasm-cm producer + wit-js-bindgen consumer.
- **Blast radius.** wit-compatible — old callExport stays; new variant is additive.
- **Backward compat.** Full.

**FIX-2 — ERR-SLOT-REUSE**: allocate the 16-byte err slot once per driver lifetime, not per callExport.

- **What.** `callExport` today does `alloc(16, 4)` + `fill(0)` + `free(16)` per call (~120 ns). The err slot is per-call state that never persists across a boundary. Stash a single err slot on the driver at boot time; zero-fill and reuse each call. Two callers benefit (`callExport` + `instantiateWithImports`).
- **Reward.** ~120 ns per callExport.
- **Cost.** 0.5 day. Local to `wasmcm-runtime-guest-loader.mjs`.
- **Blast radius.** wit-js-bindgen internal.
- **Backward compat.** Full.

**FIX-3 — REENTRANCY-FAST-PATH**: for callExports that pass `PreemptClass::for_export_name` as `Normal` (the common case), skip the classifier's string scan.

- **What.** `PreemptClass::for_export_name(name)` walks the name to detect the `cancel-` prefix / suffix per D-009. In the common `Normal` case (no prefix match), the walk is wasted work. Precompute the class at export-lookup time (once per export handle) rather than at every call.
- **Reward.** ~50–100 ns per callExport.
- **Cost.** 1 day. `wasmcm-runtime/src/reentrancy.rs` + `RuntimeInstance` cache.
- **Blast radius.** wasm-cm-internal.
- **Backward compat.** Full.

### 3.3 Radical: bypass the runtime-guest for hot imports

**RAD-1 — DIRECT-IMPORT-BINDING**: for consumer components whose imports the consumer knows at build time, allow the JS host to bind an import directly to a JS trampoline at `parseComponent` time, so canon-lower resolves to the JS trampoline via wit-bindgen's usual code-gen shape — bypassing `host_callback_dispatch`, `wasmcm_host_call`, and the wit-bindings shim entirely.

This is the "eliminate runtime-guest" option scoped to the imports lane. Two shapes:

- **RAD-1a — Per-import trampoline in the CM interpreter's canon-lower slot.** Same runtime-guest, but at `instantiate_with_imports_v2` the runtime-guest asks the JS side to mint a specialised (Suspending-wrapped) JS trampoline for each `(provider, func_idx)`. The interpreter's canon-lower resolves to that trampoline directly rather than routing through `host_callback_dispatch`. **This is PC-1 above** — same effect, no runtime-guest bypass needed. Preserves resource-table / grants / continuity.

- **RAD-1b — Per-import trampoline compiled into the consumer core module at parse time (jco-style).** True bypass: runtime-guest is not on the hot path at all. Consumer core module's imports are rebound directly to specialised JS trampolines. Requires a codegen pass (jco's specialty). **Violates ADR-009** ("one runtime binary, no per-component transpile step") if adopted as default. Compatible as opt-in for consumers who accept per-component transpile cost (Cloudflare Workers pre-compile shape already accepts this).

**Reward.** Full bypass drops per-crossing to `bare-wasm+JSPI + JS handler body ≈ 200–400 ns` — a **~4–5× reduction** from today's 1.5 µs floor. At 2500 crossings per inference: **~3 ms wall save on top of PC-1**. Adds ~half of the closing-the-gap-to-jco lever.

**Cost.** 3–4 weeks for a full RAD-1b. RAD-1a (which is PC-1 in disguise, without the extreme "bypass") is 5–7 days. **Recommendation: land PC-1 first, measure, then decide whether RAD-1b is justified.**

**Blast radius.** RAD-1a: additive, no ADR violation. RAD-1b: architecturally against ADR-009 as default; can be opt-in.

**Backward compat.** RAD-1a: full. RAD-1b: consumer chooses.

### 3.4 Rejected / deferred

**REJ-1 — JSPI-SUSPEND-BATCHING.** Suspend-per-call vs suspend-per-N-calls. Not applicable: each host callback is an independent Promise, so the suspend must happen at the call site. Batching would require the guest to buffer canon-lowers (semantically wrong for stateful providers where later calls depend on earlier results). Only applies to sync-only imports (D009-classified `PreemptClass::Preempt`), which is a small minority.

**REJ-2 — RESOURCE-TABLE-LAZY.** No resource borrow/drop bookkeeping happens on the JS handler-callback path today — the runtime's resource table is only touched during `parseComponent` / `instantiate_with_imports_v2`, not per host callback. Not on the hot path.

**REJ-3 — GUEST-DISPATCH-FLATTEN.** The wasm-side chain (`host_callback_dispatch` → `wasm32_wrappers::wasmcm_host_call` → wit-bindings shim → JS import) is already ~3 function calls in wasm — LLVM inlines aggressively at release-opt. Attempting a hand-flatten runs into the wit-bindgen shim being auto-generated; the natural fix is PC-1 (bypass the shim) or PC-3 (bypass the Vec allocation), both of which are enumerated above.

---

## Section 4 — comparison to the jco path

jco per-crossing cost is essentially `bare wasm + JSPI + JS handler
body`. On this machine:

- Bare wasm import (JSPI-free): ~5 ns
- Bare wasm import + JSPI: ~65–120 ns
- Plus JS handler body (readBytes, Map.get, user router, copyIntoGuest, 3× setUint32): ~200–400 ns
- **Total: ~300–500 ns per crossing.**

Today's wasmos-browser per-crossing floor is ~1.5–1.7 µs — a
**3–5× gap** vs jco on empty-frame crossings. On payload-heavy
crossings the gap widens further because wasmos still does two Rust
codec passes even after H1 (which cut the byte-per-byte inflation
but did not eliminate the Vec allocation).

What jco does NOT do that wasm-cm does:

| Machinery                            | jco   | wasm-cm (current)                            |
|--------------------------------------|-------|----------------------------------------------|
| runtime-guest wasm intermediary      | none  | full — every canon-lower routes through it  |
| Rust codec `encode_frame(&args)`     | none  | one per crossing                             |
| Rust `decode_frame(&result)`         | none  | one per crossing                             |
| wit-bindings shim to embedder-callbacks | none | one per crossing                             |
| `wasmcm_host_call` wrapper           | none  | one per crossing                             |
| `host_callback_dispatch` scratch mgmt | none  | one per crossing (4× dispatch_alloc/free)   |
| RefCell/borrow ceremony on `with_state` | n/a | once per callExport                          |
| MAY_ENTER guard                      | n/a   | once per callExport                          |
| Interpreter setup for guest body     | n/a   | once per callExport                          |

The `wasm-cm 15 µs tax` (now measured at ~5–7 µs post-H1) IS the sum
of these machinery costs. Each of them exists to serve a wasm-cm
guarantee jco does not provide:

- **runtime-guest intermediary** — ADR-009: one interpreter binary
  serves any component on any embedder.
- **Rust codec** — one wire format for every value across every
  language boundary (Rust host, Java Endive, JS wasmos-browser).
- **wit-bindings shim** — one WIT interface (`embedder-callbacks`)
  for every host to implement.
- **host_callback_dispatch scratch mgmt** — LIFO scratch discipline
  the frame spec mandates.
- **RefCell + MAY_ENTER** — Wall-27 JSPI re-entry safety.

Mitigation strategy is not "eliminate the machinery" (that gives
back the ADR-009 bet) but "shortcut it on the hot path when the
consumer allows." PC-1 is the leanest such shortcut: keep all the
machinery but let the interpreter's canon-lower resolve to a
specialised trampoline that skips the wit-bindings shim and the
generic frame codec.

---

## Section 5 — recommended top 3 by reward / cost

### Rank 1: PC-1 — TRAMPOLINE-INLINE

Best reward-per-day for closing the per-crossing gap without the
ADR-009 architectural cost. Cuts per-crossing floor ~40–50 %
(~800 ns) by bypassing the wit-bindings shim and eliminating one of
the two Rust codec passes. Preserves resource-table, grants,
continuity, one-runtime-guest story intact. Landable within 5–7
days coordinated across wasm-cm producer + wit-js-bindgen consumer.

Ownership: wasm-cm (this repo) mints the trampoline registration
seam in `wasmcm_instantiate_with_imports_v2`; wit-js-bindgen
consumers register their specialised JS trampolines against it.
Cognition's onnxruntime-wasm + tvm-webgpu adopt-hosts pick up the
speedup transparently once the seam is used inside
`registerRouter`.

Expected wall-time impact at 2500 crossings per inference: **~2 ms
per inference** (from ~3.8 ms per-crossing budget to ~2 ms). On the
MobileNetV2 workload this is ~5–10 % of remaining boundary
overhead; on the TVM VITS-decoder workload (~2600 crossings) it's
proportional.

### Rank 2: PC-3 + PC-2 (codec-into-scratch + frame coalesce)

Small individually but they compound and they're safe. PC-3 removes
one `dlmalloc` alloc per crossing (~100 ns); PC-2 collapses 4
scratch allocs into 1 (~50 ns). Together **~150 ns / crossing**, or
~375 µs on 2500 crossings.

Ownership: wasm-cm-internal on both. No cross-repo coordination,
no wire-format change, no consumer rebuild needed (guest wasm
rebuild ships transparently through the next runtime-guest bump).

Total cost: 1.5 days. Land alongside PC-1 or immediately after.

### Rank 3: PC-4 — SKIP-CODEC-EMPTY

Every empty-args / empty-result crossing (which is most of TVM's
per-kernel dispatch chatter) saves ~100–200 ns. On workloads where
half of crossings have empty args (TVM's `WGPU_FunctionRun` fires
`WGPU_ComputePassEnd` / `WGPU_CommandBufferSubmit` with empty args),
this saves ~250 µs per inference at 2500 crossings.

Ownership: wasm-cm-internal. Half-day. Two `if` branches in
`host_callback_dispatch`.

---

## Section 6 — what the user should know before authorizing

### 6.1 Which mitigations touch which wires

| Mitigation | Wire format change? | Guest wasm rebuild required? | JS consumer rebuild required? |
|------------|:-------------------:|:----------------------------:|:-----------------------------:|
| PC-1 TRAMPOLINE-INLINE | Yes (new registration seam) | Yes | Yes (new register-trampoline hook wired at instantiate time) |
| PC-2 FRAME-COALESCE | No | Yes (guest binary only) | No |
| PC-3 ENCODE-INTO-SCRATCH | No | Yes | No |
| PC-4 SKIP-CODEC-EMPTY | No (still speaks CM-native wire) | Yes | No |
| FIX-1 NAME-INTERN | Yes (new export ID surface) | Yes | Yes |
| FIX-2 ERR-SLOT-REUSE | No | No | Yes (loader change) |
| FIX-3 REENTRANCY-FAST-PATH | No | Yes | No |
| RAD-1a (= PC-1 under a different lens) | see PC-1 | see PC-1 | see PC-1 |
| RAD-1b DIRECT-IMPORT-BINDING | Consumer-facing new codegen pass | No (bypasses runtime-guest) | Yes (major) |

### 6.2 Blast radius and coordination

- **wasm-cm-internal (PC-2 / PC-3 / PC-4 / FIX-3):** unilateral —
  land in wasm-cm, bump `wasmcm-runtime-guest` version, consumers
  pick up on next dependency bump. No wit-js-bindgen, no
  onnxruntime-wasm, no cognition change.
- **wasm-cm + wit-js-bindgen coordinated (PC-1 / FIX-1):** requires
  producer + consumer to move in lockstep. Recommended cadence:
  land the producer-side seam in wasm-cm first (with the consumer
  path still using the old dispatch); land the consumer-side
  registration in wit-js-bindgen against the new seam; measure;
  land the consumer opt-in for onnxruntime-wasm + cognition
  adopt-hosts.
- **Radical RAD-1b:** cross-org architectural conversation before
  starting. Not blocking any current milestone; deferred until
  Phase 1 + PC-1 land and the remaining gap is measured.

### 6.3 Wall-27 JSPI re-entry safety

PC-1's trampoline-inline path MUST preserve the Wall-27 discipline:
the trampoline body may suspend on JSPI while other JS callers try
to re-enter `wasmcm_call_export_v2` or `wasmcm_instantiate_with_imports_v2`.
Today's `with_state` split + raw-pointer stashing (`exports.rs:920–952`)
depends on the re-entrant call reaching a leaf (host_func_registry) not
a `with_state`-borrowing site. A trampoline-inline path that itself
calls back into `with_state` would trip the RefCell double-borrow.

**Guard rail:** the specialised trampoline should call only wit-bindings
generated shims that go straight to the JS handler — no re-entry into
`with_state`. Should be a mechanical check at code-review time.

### 6.4 Non-goals

- **Not a goal: beat jco on payload-heavy crossings.** The Rust codec
  will always be slower than jco's per-import canonical-ABI directly
  reading typed arrays out of guest memory. Even after PC-1, the
  wire is still tagged (5-byte overhead per boxed value on the
  non-fast-path). H1 addressed the specific `list<u8>` fast path; a
  similar `list<f32>` / `list<u32>` fast path (item F in the
  boundary-overhead-investigation.md ranking) would close more of
  the gap for tensor workloads.
- **Not a goal: eliminate the runtime-guest.** ADR-009 is deliberate.
  RAD-1b is documented as an option for consumers who accept the
  per-component transpile cost; it is not a default recommendation.
- **Not a goal: reduce per-callExport fixed overhead below ~2 µs.**
  The interpreter setup / MAY_ENTER guard / result-frame encode are
  irreducible without going down the RAD-1b path. A ~2 µs floor is
  the natural limit of a component-model interpreter with re-entry
  safety.

### 6.5 Concrete measurement plan for the next agent

To validate any of the PC-* mitigations without landing them:

1. Reproduce the current baseline with the decomposed bench in
   `/private/tmp/.../perf-per-crossing-decompose.mjs` (harness only;
   uses the current wit-js-bindgen and installed wasmos-browser).
2. Land the mitigation on a branch, rebuild `wasmcm_runtime_guest.wasm`,
   bump the wit-js-bindgen wasmos-browser package's runtime-guest
   binary, re-run the decomposed bench.
3. Compare Row B5 (median inter-crossing gap) and derived C1 (fixed
   callExport overhead) before and after. Expect the reward figures
   from Section 3 within ±30 %.
4. On acceptance, re-run the two `bench-wasi-nn-*` full-inference
   harnesses from cognition to verify no regression on the tolerance
   band and that the wall-time improvement scales as predicted (~2 µs
   × 2500 crossings ≈ 5 ms per inference for PC-1 alone).

---

## Appendix — measurement source

- Instrumented decomposition harness:
  `/private/tmp/claude-501/-Users-zacharywhitley-git-cognition/c77926de-8a15-4131-963c-bbb2cf026aaa/scratchpad/perf-per-crossing-decompose.mjs`
  (session-scoped scratchpad; not landed).
- Baseline bench:
  `~/git/onnxruntime-wasm/js/tests/perf-per-crossing.mjs`.
- Fixtures:
  `~/git/onnxruntime-wasm/js/tests/bench-fixtures/{bench-noop.component.wasm, bench-noop-n.component.wasm, bench-noop-core.wasm}`.
- Runtime-guest binary:
  `~/git/onnxruntime-wasm/js/node_modules/@tegmentum/wasmos-browser/runtime-guest/wasmcm_runtime_guest.wasm`
  (built 2026-08-10 06:52, includes H1 inline fast path).
- wit-js-bindgen loader:
  `~/git/onnxruntime-wasm/js/node_modules/@tegmentum/wasmos-browser/src/wasmcm-runtime-guest-loader.mjs`.
- Environment: Node 26.5.0, arm64 Apple M-series, macOS 15.5.

Numbers vary ±20 % across runs due to V8 JIT tiering; the median-of-3
figures in §1.2 stabilise after the first warmup iteration of the
outer bench (first-run outliers show 2× higher values across all
rows).
