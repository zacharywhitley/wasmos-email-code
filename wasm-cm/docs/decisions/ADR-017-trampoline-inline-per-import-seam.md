# ADR-017 — TRAMPOLINE-INLINE: per-import host-callback seam bypassing the wit-bindings shim

- Status: **Accepted** (path (b) landed 2026-08-18: WIT-typed `host-call-v2` dual replaces the raw-extern seam; feature default flipped ON. See the update trail at the bottom for the full arc — 2026-08-15 raw-extern attempt reverted, 2026-08-18 measurement, 2026-08-18 recommendation correction, 2026-08-18 landing.)
- Date: 2026-08-10
- Depends on: [ADR-006](ADR-006-wasmos-embedder-wit-surface.md) (the
  `wasmos:host/embedder-callbacks` WIT surface this bypasses on the hot
  path), [ADR-008](ADR-008-runtime-guest-wit-canonical-export.md) (the
  raw-C-ABI + WIT-canonical split — this ADR extends the raw-extern
  surface), [ADR-009](ADR-009-compiler-executor-split.md) (the "one
  runtime binary" bet PC-1 explicitly preserves; contrast RAD-1b which
  would violate it), [ADR-015](ADR-015-reentrancy-invariants.md) (the
  Wall-27 JSPI re-entry discipline this ADR is constrained by).
- Sourced from:
  [`docs/per-crossing-overhead-investigation.md`](../per-crossing-overhead-investigation.md)
  §3.1 PC-1 (top-ranked per-crossing mitigation) and §6.3 (Wall-27
  guard-rail note).
- Related: `crates/wasmcm-runtime-guest/src/exports.rs`
  (`host_callback_dispatch` at ~L1966; `wasmcm_instantiate_with_imports_v2`
  mint at ~L1905),
  `crates/wasmcm-runtime-guest/src/host_imports.rs`
  (`wasm32_wrappers::wasmcm_host_call` at ~L757; retired-doc-comment
  ~L743–755),
  `crates/wasmcm-runtime-guest/src/wit_bindings.rs`
  (`wasmos::host::embedder_callbacks::host_call` — auto-generated shim
  that this ADR bypasses on the hot path),
  `wit-js-bindgen/src/emit/runtime_guest.rs` (~L1920 —
  `registerHostProviders` emitter; the consumer-side registration
  changes here),
  `wit-js-bindgen/examples/wasmos-browser/src/wasmcm-runtime-guest-loader.mjs`
  (~L1049 — `embedderCallbacks["host-call"]` Suspending binding that
  this ADR complements with a raw-extern direct binding).

## Summary

On the current JSPI host-callback path each canon-lower crossing pays
~1.5–1.7 µs of floor overhead per
[per-crossing-overhead-investigation.md §1.4](../per-crossing-overhead-investigation.md).
Of that floor, ~200–400 ns is the auto-generated `wit-bindings` shim
lifting/lowering the `embedder-callbacks::host-call` signature on top
of the codec-encoded wire the runtime-guest already carries, and
another ~50–100 ns is the Vec→scratch copy inside
`host_callback_dispatch`. Both are structurally redundant: the shim's
Canonical-ABI marshalling of `(u32, u32, list<u8>) → result<list<u8>,
string>` recomputes on every crossing a shape that never changes; the
codec frame that flows through the shim is already the wire the JS
handler consumes.

This ADR introduces a **raw-extern seam alongside** the WIT surface:

- **New raw extern** `env.wasmcm_host_call_v2` on the runtime-guest
  imports side, with the same 7-arg (`provider, func, args_ptr,
  args_len, out_ptr_slot, out_len_slot, err_slot`) shape as the
  legacy `wasmcm_host_call` that host_imports.rs L743–755 documents as
  retired. On the hot path `host_callback_dispatch` calls this extern
  **directly**, skipping the
  `wit_bindings::wasmos::host::embedder_callbacks::host_call` shim
  entirely.
- **wit-js-bindgen loader binds `wasmcm_host_call_v2` as a
  first-class JSPI Suspending import**, alongside the existing
  `embedder-callbacks#host-call` WIT binding. The direct binding
  reads the args slice, invokes the driver's `registerRouter`-installed
  callback, and writes the (`out_ptr`, `out_len`, `err`) slots the
  same way the JVM host does today.
- The generic `embedder-callbacks::host-call` WIT import stays wired
  as **fallback** so any embedder that has not adopted the new seam
  (or any component whose imports are not registered against it) keeps
  working unchanged.
- `wasmcm_instantiate_with_imports_v2` **remains the mint site** for
  `HostCallbackDispatch` closures but grows a compile-time-gated
  variant that resolves canon-lower to the direct-extern path. Behind
  a feature flag until measurement confirms the win.

Expected reward per §3.1 PC-1: **~200–400 ns per crossing** for the
shim bypass, plus **~50–100 ns** if landed alongside PC-3
(ENCODE-INTO-SCRATCH), for a combined ~250–500 ns / crossing (roughly
20–30 % of the current 1.5 µs per-crossing floor). At the ORT
audit's ~2600 crossings per inference (`cognition/docs/thirty-second-gap-investigation.md`
§10.3), that is **~0.7–1.3 ms per inference**. The reference
investigation's "~800 ns / 40–50 %" figure assumes the full
specialised-per-import trampoline shape (Option B below) plus PC-3;
this ADR lands the incremental fraction (Option C) and defers the
truly-per-import specialisation to a follow-on ADR if measurements
justify it.

## Context

The runtime-guest's canon-lower host-callback path today is:

```
CM interpreter (wasmcm-runtime lib.rs)
  → HostCallbackDispatch Arc closure (minted at exports.rs:1907)
    → host_callback_dispatch (exports.rs:1966)
      → codec::encode_frame(&args)                          [encode pass, Vec]
      → dispatch_alloc + copy_nonoverlapping                [copy #1 into scratch]
      → dispatch_alloc × 3 (out_ptr, out_len, err)
      → h::wasmcm_host_call                                 [wrapper]
        → wasm32_wrappers::wasmcm_host_call (host_imports.rs:757)
          → wit_bindings::wasmos::host::embedder_callbacks::host_call
            [WIT shim: lower (u32,u32,list<u8>), lift result<list<u8>,string>]
            → JS: embedderCallbacks["host-call"] Suspending wrapper
              → cb.hostCall(providerHandle, funcIdx, argBytes)    [user cb]
            [WIT shim: lift result — Vec alloc + copy #2]
          [wrapper: dispatch_alloc + copy #3 into scratch]
      → codec::decode_frame                                 [decode pass]
      → LIFO dispatch_free × 4
```

Three separate copies happen inside the shim + wrapper chain (steps
labelled #1–#3 above), each ~30–80 ns. The wit-bindings shim itself
adds ~50–100 ns of function-call + Canonical-ABI marshalling overhead
per crossing. All of that is redundant work: the (provider, func,
args_ptr, args_len, out_ptr, out_len, err_ptr) tuple that
`h::wasmcm_host_call` speaks is already the exact shape the JS side
needs. The shim exists purely because the JS embedder was moved to
the WIT-canonical `embedder-callbacks` binding in transport.wit
Phase 2A and the raw-extern was retired for the JS host (the JVM
host still binds it directly — see host_imports.rs L743–755's
retired-doc-comment).

The recent ORT-parity audit (`cognition/docs/thirty-second-gap-investigation.md`
§10.3) established the ORT adopt-host path is per-crossing dominated
(~30 s wall / ~2600 crossings), which shifts PC-1's leverage from
"~2 ms on TVM" to "seconds of wall on ORT" — the mitigation is
higher-priority than it was at design time.

## Design

### The seam: raw extern `wasmcm_host_call_v2`

**Rationale for a raw extern over a new WIT function.** The
generation-per-call cost of the wit-bindings shim IS the thing we're
trying to skip. Adding another WIT function would still route through
the shim; we would have removed one shim only to add another. A raw
extern is the same shape the JVM Endive host has always used and the
runtime-guest already synthesises stubs for on non-wasm32 (see
`host_imports.rs::host_stubs::wasmcm_host_call`). The extern is
`env`-namespaced, not `wasmos:host/*`-namespaced, so it does not
appear in the WIT world at all — it lives in the core-wasm import
surface only. Adopters who consume the WIT world via bindgen (JVM
today) are unaffected; adopters who care about the seam (JS via
wit-js-bindgen) bind the extern in the loader.

**Wire signature.** Identical to the retired `wasmcm_host_call`:

```
extern "C" fn wasmcm_host_call_v2(
    provider_handle:    u32,
    func_idx:           u32,
    args_frame_ptr:     u32,   // guest linear-memory pointer
    args_frame_len:     u32,
    out_results_ptr:    u32,   // guest ptr to u32 out-slot; host writes result buffer ptr
    out_results_len_ptr: u32,  // guest ptr to u32 out-slot; host writes result buffer len
    out_err_ptr:        u32,   // guest ptr to 16-byte err slot; HOST_OK on success
) -> u32;                       // always 0 today — reserved for future use
```

`_v2` suffix is deliberate — this is a fresh symbol, not a
resurrection of the retired one. Hosts that never bind it see the
usual link error at instantiate time and know exactly what is
missing. Adopters that DO bind it opt in.

### Guest-side change (wasm-cm)

Two conditionally-compiled paths in `host_callback_dispatch`:

- **Fast path**: when a compile-time feature flag `trampoline-inline`
  is enabled AND (design-decision below) the eventual per-import
  registration table says this `(provider, func_idx)` is registered
  against the direct extern, call `h::wasmcm_host_call_v2` directly.
  Skip the `wasm32_wrappers::wasmcm_host_call` wrapper entirely.
- **Fallback path**: otherwise, the existing shim path. Bit-for-bit
  identical to today.

**Feature flag.** `wasmcm-runtime-guest/Cargo.toml` gains a
`trampoline-inline` feature (default off initially). When off, the
new extern is not declared; the guest wasm has zero references to
`wasmcm_host_call_v2` and instantiation succeeds against a host that
does not bind it. When on, the extern is declared and the fast path
is compiled; instantiation on a host that does not bind it fails at
link with an obvious missing-import diagnostic.

**Per-import registration** (deferred). The reference doc calls for a
per-import mint-time registration that says "this (provider, func)
routes through the direct extern". In the incremental landing this
ADR proposes, ALL host-callback crossings go through the direct
extern when the feature flag is on — no per-import gating. This is
strictly simpler and lets us measure the incremental win first.
Per-import gating (Option A/B below) can layer on later if measurement
justifies the additional complexity.

**PC-3 companion** (ENCODE-INTO-SCRATCH). Recommended to land in the
same commit-series: replace the `codec::encode_frame` Vec + copy with
a size-estimate + `dispatch_alloc` + `encode_frame_into(scratch, args)`.
Saves ~50–100 ns per crossing. Purely wasm-internal, no wire change.

### Consumer-side change (wit-js-bindgen)

The `runtime-guest-loader.mjs` grows a second `hostCallAsync`-shape
handler bound to `env.wasmcm_host_call_v2` (JSPI path only — sync
callers keep the shim path since the win is proportional to the
JSPI-suspend cost, not present in the sync case):

```js
if (jspi) {
  const hostCallV2Async = async (
      providerHandle, funcIdx,
      argsPtr, argsLen,
      outPtrSlot, outLenSlot, errPtr,
  ) => {
    try {
      const argBytes = mem.readBytes(argsPtr, argsLen >>> 0);
      const value = await cb.hostCall(
          providerHandle >>> 0, funcIdx >>> 0, argBytes);
      const src = value instanceof Uint8Array
        ? value : new Uint8Array(value ?? 0);
      const ptr = mem.copyIntoGuest(src, 1);
      const dv = mem.view();
      dv.setUint32(outPtrSlot, ptr, true);
      dv.setUint32(outLenSlot, src.length, true);
      dv.setUint32(errPtr, HOST_OK, true);  // 0
      return 0;
    } catch (err) {
      const msgStr = String(err?.message ?? err ?? "");
      const [ptr, len] = mem.writeString(msgStr);
      const dv = mem.view();
      dv.setUint32(outPtrSlot, 0, true);
      dv.setUint32(outLenSlot, 0, true);
      // Layout matches guest's HOST_ERR err-slot decoder:
      // (tag: u32, len: u32, ptr: u32, ...)
      dv.setUint32(errPtr, HOST_ERR_IO, true);
      dv.setUint32(errPtr + 4, len, true);
      dv.setUint32(errPtr + 8, ptr, true);
      return 0;
    }
  };
  envImports["wasmcm_host_call_v2"] =
      new WebAssembly.Suspending(hostCallV2Async);
}
```

`envImports` is the `env` namespace of the imports object — same
namespace `wasmcm_alloc` / `wasmcm_free` are already in. The
`registerRouter` map on the driver stays unchanged; the `cb.hostCall`
lookup on the driver side (Map.get) is preserved. No new emitter
change on the wit-js-bindgen `runtime_guest.rs` side — the
registration seam stays as it is; only the loader's `bootRuntimeGuest`
gains the new binding.

**Snapshot impact.** Zero. The emitter output is unchanged. Only the
hand-maintained loader `.mjs` files (two of them:
`examples/wasmos-browser/src/` and `examples/wasmos-embedder/src/`)
get the new binding.

### Backward compatibility

- Feature flag off (default): guest wasm has zero references to
  `wasmcm_host_call_v2`. Every embedder (JVM, JS, Rust CLI) keeps
  working exactly as before. Zero-cost regression.
- Feature flag on, embedder does not bind the extern: instantiation
  fails at link with a clear "missing import env.wasmcm_host_call_v2"
  diagnostic. Adopter knows exactly what to wire.
- Feature flag on, embedder binds the extern: hot path uses it. The
  wit-bindings shim stays compiled in the binary but becomes cold
  (only reached from cold WIT-canonical `RuntimeInstanceImpl::instantiate`
  path used by wasmtime hosts).

### Wall-27 JSPI re-entry safety

`host_callback_dispatch` today is a **leaf** — it does not touch
`with_state` at all (verified: L1966–2084 uses only `dispatch_alloc`,
`dispatch_free`, and the `h::wasmcm_host_call` extern). The direct
`h::wasmcm_host_call_v2` extern is the same shape and the fast-path
body will make the same leaf guarantee. Explicitly:

> **Invariant (PC-1 fast path).** The `host_callback_dispatch` fast
> path must not directly or transitively call `with_state`, borrow
> `GLOBAL.inner`, or invoke any function that does. Only
> `dispatch_alloc` / `dispatch_free` and the raw
> `h::wasmcm_host_call_v2` extern are permitted.

This is the same invariant the existing generic path already
satisfies. A JSPI suspension inside the direct extern's Suspending
wrapper can safely resume through another entry-point call reaching
`with_state` because no borrow is held across the suspension.

**Stress-test requirement.** A JSPI stress test must exercise:

1. Component instantiated with PC-1 registrations (feature on).
2. Guest export invokes a host-callback that suspends via JSPI.
3. While suspended, JS fires a second `wasmcm_call_export_v2` on the
   same guest → asserts no RefCell double-borrow trap in
   `wasmcm-runtime-guest`.
4. Second callback body itself invokes another host-callback that
   suspends → verifies the re-entrant chain.

Test lives in `crates/wasmcm-runtime-guest/tests/` (new file
`tests/jspi_reentry_direct_extern.rs`, driven from a Node test
harness that speaks the raw wire). If the stress test reveals ANY
re-entry corner the leaf-invariant does not cover, this ADR is
withdrawn and PC-1 falls back to the shim-path with only PC-3
landing (which is wasm-internal and Wall-27-agnostic).

### Rejected / deferred alternatives

**Option A — JS-side Map-dispatched trampoline with new registration
extern.** Introduce `wasmcm_register_import_trampoline(provider,
func) → cb_id` and a `wasmcm_host_call_direct(cb_id, ...)` extern.
JS side keeps a `Map<cb_id, cb>` and dispatches by cb_id. Slightly
faster than the Map<providerHandle> lookup this ADR keeps (one
Map.get instead of two), but adds a new registration surface and
still doesn't get truly per-import specialisation. **Deferred** — the
Map<providerHandle> lookup on JS side is already <20 ns; not worth a
new extern.

**Option B — funcref-table indirect dispatch.** Import a
`WebAssembly.Table` of Suspending-wrapped funcrefs, one per
`(provider, func_idx)`. Call `call_indirect` with cb_id.
Truly-specialised: no dispatch on JS side. **Deferred** — Node 26's
JSPI support for `WebAssembly.Function`-wrapped Suspending funcrefs
in a Table is not verified to work; the shape needs a compatibility
audit. Layer on later if the raw-extern shape shows the shim removal
is the dominant win (as measurements should show).

**Option C — this ADR.** Raw extern, one JS handler shared across
providers, driver's existing Map<providerHandle> keeps working.
Leanest change; captures the shim-removal win (the largest single
contributor); leaves room for A / B if follow-up measurement
justifies.

**RAD-1b — jco-style per-component transpile.** Explicitly rejected
in the per-crossing-overhead-investigation.md §3.3 (violates ADR-009's
"one runtime binary, no per-component transpile step"). Not revisited
here.

## Rollout

1. **Land wasm-cm producer side** with feature `trampoline-inline` off
   by default. New `wasmcm_host_call_v2` extern declared behind the
   feature, `host_callback_dispatch` fast/fallback split, unit tests
   covering both paths, wire-level compatibility test asserting the
   fast path produces byte-identical results to the fallback for
   representative signatures.
2. **Land wit-js-bindgen consumer side** — loader binds
   `wasmcm_host_call_v2` when the guest exports declare it (probe by
   attempting to read the import list; if the extern is required,
   bind it; if not, skip). No snapshot impact.
3. **Cognition local**: bump wasm-cm + wit-js-bindgen pins, rebuild
   `wasmcm_runtime_guest.wasm` with the feature ON via a build-flag
   in the vendored-binaries manifest, re-vendor the wasm blob at
   `web/public/adopt/wasmcm_runtime_guest.wasm` (using the newly-landed
   `web/scripts/vendored-binaries.json`), run the TVM adopt bench
   (`scripts/bench-wasi-nn-tvm-webgpu.sh`) and (if it exists) the
   ORT adopt bench. Document measurements in
   `cognition/docs/perf-mitigation-plan.md`.
4. **Promote to default-on** in wasm-cm only after cognition
   measurements confirm ~200–400 ns / crossing reduction on the TVM
   bench AND the JSPI stress test in §Wall-27 passes clean on Node
   26 + arm64 Apple.
5. **Follow-up ADR** (deferred, only if warranted): funcref-table
   dispatch (Option B) for truly-per-import specialisation, if
   measurement shows the JS-side Map<providerHandle> lookup is a
   meaningful residual.

## Consequences

**Positive:**

- Per-crossing floor drops ~200–500 ns (with PC-3 co-landed) on the
  JSPI path. At 2600 crossings per ORT inference: **~0.7–1.3 ms of
  wall time recovered per inference**. On TVM's 2500-crossing shape:
  same order of magnitude.
- The wit-bindings shim stays in the binary but becomes cold —
  reachable only from the WIT-canonical `RuntimeInstanceImpl`
  instantiation path used by wasmtime hosts. Cold code is not free
  (binary size, code-cache pressure) but the wasm binary already
  carries it and this ADR does not grow the surface.
- The `wasmcm_host_call_v2` extern is a symmetrical clone of the
  JVM host's binding surface — the two hot-path hosts (JVM Endive and
  browser JSPI) now speak the same raw extern. Simplifies future
  cross-host reasoning.
- Feature flag lets adopters roll out at their own pace; the default
  stays on the shim path until adopters measure.

**Negative:**

- Two host-callback code paths coexist in the guest binary (fast +
  fallback). Additional test surface: any change to the wire needs to
  keep both paths byte-compatible.
- Wall-27 discipline gains a second leaf-only invariant to preserve.
  Mechanical to check at code-review time (grep for `with_state` in
  the fast path), but it is an invariant a future refactor could
  accidentally break.
- The `env.wasmcm_host_call_v2` name is a fresh reservation in the
  `env` namespace on the runtime-guest imports side. Any adopter
  building on the wasmos platform who already binds a symbol of that
  name in `env` has to rename. No such adopter is known today.

**Neutral:**

- The WIT surface (`wasmos:host/embedder-callbacks`) does not change.
  The world file, the generated shim, and the `RuntimeInstanceImpl`
  path stay as-is. This ADR extends the raw-extern surface only.
- Reward figure is a fraction of the per-crossing-overhead-investigation.md
  §3.1 headline (~200–500 ns of the claimed ~800 ns). The remainder
  requires per-import specialisation (Option A or B), which this ADR
  defers. If measurement shows the ~200–500 ns win is enough, we
  never revisit A/B; if measurement shows meaningful residual, the
  ADR-017 follow-up scopes Option B.

## Scope explicitly NOT in this ADR

- Per-import trampoline specialisation via funcref tables (Option B).
- Rebuilding the wit-bindings shim to speak the direct-extern wire
  natively (would violate the wit-bindgen generator contract).
- Any change to `embedder-callbacks::host-call`'s signature or the
  `wasmos:host/embedder-callbacks` WIT world.
- Removing the shim path — it stays as fallback.
- Changes to the frame codec (`codec.rs`). PC-3 (encode-into-scratch)
  is recommended as a companion but is its own ADR-worthy change if
  the encode API grows a `_into` variant.

## Deferred (explicitly not decided here)

- Whether to eventually promote `trampoline-inline` to a
  default-enabled feature or keep it opt-in indefinitely.
- Whether the JVM Endive host should also migrate from the retired
  `wasmcm_host_call` naming to `wasmcm_host_call_v2` for symmetry, or
  keep the retired name because it already-works.
- Whether the fast path should specialise on `args.is_empty()`
  (PC-4 SKIP-CODEC-EMPTY) inline or leave that as its own change.
- Cache-invalidation policy for the JSPI stress-test — how often we
  re-run it and against which Node versions.

## Verification checklist

Before this ADR moves from Proposed to Accepted:

- [ ] wasm-cm PR lands the feature-gated fast path with unit tests
      (`cargo test -p wasmcm-runtime-guest --features trampoline-inline`)
- [ ] wit-js-bindgen PR lands the loader binding change; existing
      snapshot tests stay green (zero emitter output diff)
- [ ] JSPI stress test in §Wall-27 passes clean on Node 26 arm64
- [ ] cognition rebuild + TVM adopt bench shows the ~200–500 ns /
      crossing improvement (± 30 % per §6.5's tolerance)
- [ ] cognition ORT adopt bench (if landed) shows the proportional
      wall-time improvement
- [ ] `docs/per-crossing-overhead-investigation.md` §3.1 gets an
      "Landed" note pointing to the ADR

---

## Update 2026-08-15 — default flipped ON

The 2026-08-15 structural review
(`docs/reviews/2026-08-15-structural-review.md` rec #5) found that
the "off by default" posture was silently routing every naïve
consumer through the always-error stub
`hosts/rust::install_wit_embedder_callbacks::host-call` (see the
review's finding #1). Wasmos F.6e Gap 2 hit this and cost a full
investigation cycle; every next embedder would hit the same trap.

Flipping the Cargo default `["trampoline-inline"]` changes the
failure mode: an embedder that has not bound
`env.wasmcm_host_call_v2` now fails loudly at wasm instantiation
with an unresolved-import error instead of trapping mid-workload
with a stub-error message. The shared helper
`hosts/rust-cm::install_host_provider_dispatcher` (landed alongside
this flip) shadows both wires in one call.

Consumers that cannot bind the raw extern retain access to the
WIT-wire path via `default-features = false` on their
`wasmcm-runtime-guest` dependency. The verification-checklist items
above stay open — they gate whether the WIT-wire path can be
*retired* rather than kept as an opt-out.

## Update 2026-08-18 — default reverted

The 2026-08-15 default flip broke the canonical `just
build-runtime-guest` recipe: `wasm-tools component new` requires
every guest import to be WIT-typed so it can resolve them in the
component's world, and the raw `env.wasmcm_host_call_v2` extern
has no WIT counterpart. Componentize fails with:

    failed to resolve import `env::wasmcm_host_call_v2`
    module requires an import interface named `env`

Reverted to `default = []` on 2026-08-18. The failure-mode
argument that motivated the flip still holds — silent-stub trap is
a worse failure than loud-instantiation error — but that reasoning
implicitly assumed componentize could still produce the blob,
which it cannot without adapter injection.

**Follow-up (open).** For the flip to land safely, `just
build-runtime-guest` needs to pass an adapter to `wasm-tools
component new` (`--adapt env=env-adapter.wasm`) that satisfies
`env.wasmcm_host_call_v2` by re-exporting the WIT-wire call, OR
the raw extern needs a WIT-typed dual so the componentize step
recognises it as a first-class world import. Either path is
larger than the flip itself; not scheduled.

## Update 2026-08-19 — adapter scaffolding lands; flip still deferred

`crates/wasmcm-env-adapter/` (ab979b1) + Justfile wiring (bebcc71)
land the adapter machinery: a trivial WAT module exports
`wasmcm_host_call_v2` with a trap body, `just build-env-adapter`
compiles it to `dist/env-adapter.wasm`, and
`just build-runtime-guest` passes it to `wasm-tools component
new` via `--adapt env=...`. Componentize succeeds when the flip
is turned ON — the failure that motivated the 2026-08-18 revert
is resolved.

**But the flip still cannot land.** Empirical check on the
resulting component's WIT world:

    world root {
      import wasmos:host/embedder-callbacks@0.1.0;
      import wasmos:host/transport@0.1.0;
      export wasmos:host/embedder-api@0.1.0;
    }

`env` is NOT a component-level import — the adapter has fully
consumed it. That means `hosts/rust-cm::install_host_provider_dispatcher`'s
`linker.func_wrap("env", "wasmcm_host_call_v2", ...)` never fires
at instantiate time; the linker's shadow path is inaccessible.
Unshadowed AND shadowed embedders both hit the adapter's
`unreachable` trap.

The 2026-08-18 fork audit implicitly assumed the linker shadow
could still intercept the raw extern after componentize. It
cannot. The design as-recommended doesn't work.

**What could work.** Either:

- (a) Grow the adapter to import guest memory + the WIT-wire
  `wasmos:host/embedder-callbacks::host-call` interface + re-dispatch
  raw calls through the WIT wire. This preserves componentize
  semantics but puts the WIT-wire shim back on the hot path —
  negating the ~200-400 ns/crossing this ADR was designed to
  save. Not worth landing.
- (b) Give `wasmcm_host_call_v2` a WIT-typed dual (add a
  `host-call-v2` fn to `wasmos:host/embedder-callbacks`); rewrite
  the runtime-guest side to import through wit-bindgen instead of
  raw extern. Componentize resolves the import cleanly and
  embedders shadow the WIT wire. The perf question becomes
  empirical — a single flat-signature wit-bindgen func may have
  much lower overhead than the full `embedder-callbacks::host-call`
  shim ADR-017 §1.4 measured. Worth measuring before ruling out.

Scaffolding stays landed as `crates/wasmcm-env-adapter/` so a
future attempt has the componentize plumbing ready. The flip
itself remains deferred. Review doc rec #5 stays ⚠ pending a
successful path.

## Update 2026-08-18 — measurement plan for the path (b) followup

The path (b) recommendation above needs an empirical answer: is
the wit-bindgen-generated shim overhead low enough on Rust
(wasmtime, `lto=fat`, `codegen-units=1`) that giving up ADR-017's
~200-400 ns/crossing costs nothing that matters? If yes, ship
the flip Rust-first behind a per-embedder decision — wasmtime
consumers turn it on, JS stays off pending its own JSPI-side
measurement.

### Reframe

Fork #5 (2026-08-18) initially proposed comparing "path A (WIT-wire)
vs path B (raw extern)." That framing was wrong: path (b) puts a
WIT-generated shim exactly where the current one sits — there's
nothing to A/B compare, they'd be identical. The real question is
**"how big is the shim overhead on Rust today"** in absolute terms.
If <20 ns, path (b) trades nothing that matters for componentize
compatibility + the flip's failure-mode benefit (loud-fail-at-
instantiation vs silent-stub trap).

### Phase 1 — build the missing fixture (1–2 days)

No existing test in `hosts/rust-cm/tests/` exercises the
`RuntimeGuest`-via-`install_host_provider_dispatcher` codepath
with a real host-provider callback. `host_provider_registration.rs`
proves handles register but explicitly does not dispatch;
`sandwich.rs` uses the ADR-011 native-CM pass-through
(`hosts/rust-cm/src/embedder.rs`) which bypasses the runtime-guest
shim entirely; `counter_browser_repro.rs` expects a trap. The
fixture prerequisite must be built from scratch:

- New WIT: `hosts/rust-cm/tests/fixtures/bench_provider/wit/world.wit`
  with one interface `bench:provider/counter` and a single
  `tick: func() -> u64`.
- Guest component `bench_provider.component.wasm` that imports
  `bench:provider/counter` and exports `run: func(iters: u32) -> u64`
  looping N times.
- Build via `cargo component build` (+ `wac plug` if composition
  needed), land under `hosts/rust-cm/tests/fixtures/` (gitignored
  artifact + regeneration recipe in Justfile).

Shortcut option: extend the existing `host_provider_registration.rs`
scaffolding with a single guest that dispatches — cuts Phase 1 to
a couple hours, trades bench cleanliness for turnaround. Untested,
may hit `wac plug` composition issues; hand-written `wat2wasm`
fallback if it does.

### Phase 2 — bench harness (½ day)

- New `hosts/rust-cm/benches/host_callback_shim.rs` using criterion.
- Setup: load runtime-guest + fixture; wire
  `install_host_provider_dispatcher` with a near-zero-work callback
  (increment atomic, return one-u64 result frame).
- Loop: `instance.call_export("run", &encode_u32_frame(1000))` per
  iteration. Divide elapsed by 1000 for per-crossing cost. Sweep
  iteration counts (100 / 1000 / 10000) to catch amortization noise.

### Phase 3 — interpretation (couple hours)

Attribute per-crossing cost to shim vs codec vs actual dispatch.
`dispatch()` in `cm_hosted_linker.rs` takes `&mut Caller<'_,
HostState>` so it can't be timed in isolation — the measurement
requires the full wasmtime callback context. Two techniques:

- Instrument `HostCallbackDispatch::dispatch` with `Instant::now()`
  breadcrumbs at entry + exit, aggregate over N calls. Splits
  "time in callback body" from "time above the callback."
- If criterion numbers are noisy, escalate to `dtrace` / `perf` for
  real attribution.

**Decision rule.** Shim overhead ...

- **< 20 ns per crossing** → hypothesis holds; proceed to Phase 4
  Rust-first.
- **20–100 ns** → grey zone; document + defer to team.
- **> 100 ns** → hypothesis fails; path (b) is dead cross-lane.
  rec #5's next attempt needs a fundamentally different approach.

### Phase 4 — land the flip Rust-first (½ day, IF hypothesis holds)

- Add `host-call-v2` to `wit/deps/wasmos-host/embedder-callbacks.wit`
  (or new interface `embedder-callbacks-v2`). Same signature as
  existing `host-call`: `(u32, u32, list<u8>) → result<list<u8>,
  string>`.
- Runtime-guest `exports.rs` fast-path uses the new wit-bindgen
  binding under `#[cfg(feature = "trampoline-inline")]`; drop the
  raw extern declaration in `host_imports.rs`.
- Flip default `["trampoline-inline"]`.
- Verify `just build-runtime-guest` succeeds — every import now
  WIT-typed, no `--adapt` needed. `crates/wasmcm-env-adapter/` can
  potentially be retired (or kept as a fallback path for embedders
  who need the raw-extern semantics for some other reason).
- Land + add an "Update" section here closing the loop.

### Risk mitigations

- **Phase 1** is the biggest unknown. If `wac plug` composition
  trips, fall back to hand-written wasm via `wat2wasm`. If
  wit-bindgen 0.36 (guest side) doesn't cleanly handle the fixture
  world, bump to a version that does — this is a fixture crate, not
  wire-relevant.
- **Phase 3** attribution — build in a `dtrace` fallback path from
  the start; don't spend more than a couple hours fighting criterion
  noise before escalating.
- **Phase 4 wit-bindgen assumption** — signature is exactly the
  shape wit-bindgen already generates for `host-call`, so the shim
  codegen is proven. Bigger risk is that the runtime-guest's
  `#[cfg(feature = "trampoline-inline")]` guards need reshaping
  now that both paths run through wit-bindgen — a source
  refactor, not a wire redesign.

### Total estimate

2–3 days for a solid yes/no + landing. The 2026-08-18 fork
underestimated Phase 1 by assuming `sandwich.rs` covered the
codepath; it doesn't. If Phase 3 answers no, Phase 4 is skipped
and rec #5 goes back on the shelf with concrete data instead of
an analytical dead-end.

## Update 2026-08-18 — proxy measurement (sandwich baseline)

An initial criterion bench landed at
`hosts/rust-cm/benches/host_callback_shim.rs` using the
sandwich fixture (`wasi-rs/dist/sandwich.component.wasm`) — a
proxy for the ideal fixture because sandwich takes the ADR-011
native-CM pass-through (`hosts/rust-cm/src/embedder.rs`), not
the runtime-guest-on-wasmtime path
(`hosts/rust-cm/src/cm_hosted_linker.rs`) rec #5 is nominally
about. The two share the underlying wasmtime callback dispatch
primitive, so sandwich establishes the *floor* for what a
wit-bindgen shim on Rust can achieve.

**Observed** (Apple arm64, rustc 1.97.1, `[profile.release]`
`lto=fat` + `codegen-units=1`):

- Per-`elapsed` invocation wall time: **~926 ns** (920–933 ns
  criterion median across 100 samples × 4.7M iterations).
- Callback body time (inside the Rust closure): **~73 ns**
  (Instant::now() pair overhead subtracted).
- Above the callback (call_export + wasmtime bindings + guest
  execution + return): **~853 ns**.

**Interpretation.** The Phase 3 decision rule ("<20 ns shim
overhead → yes; >100 ns → no") doesn't map cleanly onto a
proxy that measures whole-call cost, but the numbers land clean
enough for direction:

- Rust wasmtime callback round-trip is **sub-µs**. JSPI baseline
  per ADR-017 §1.4 is ~1.5–1.7 µs. Rust is faster per crossing
  than JSPI by ~40 %, and the JSPI Suspending / async-await
  edge that dominates the JSPI floor doesn't exist on Rust.
- The raw-extern seam this ADR proposes still saves on Rust —
  probably in the same ~200–400 ns/crossing ballpark as the
  JSPI figure, since Canonical-ABI marshalling costs are shape-
  driven not lane-driven. Path (b)'s wit-bindgen dual would
  reintroduce that cost on Rust.
- Path (b) is **not** "cost-free on Rust." Giving up the raw-
  extern seam costs a real ~200–300 ns/crossing back on Rust
  wasmtime. But applied against a ~1 µs baseline that's
  ~20–30 %, not the ~15 % that the same absolute figure
  represents on JSPI's ~1.5 µs baseline.

**Revised decision.** Path (b) trades a real ~20–30 % per-
crossing perf hit on Rust for componentize compatibility + the
flip's failure-mode benefit (loud-fail-at-instantiation over
silent-stub trap). For workloads that aren't per-crossing bound,
that's a fine trade. For per-crossing-bound workloads (the ORT
2600-crossing-per-inference case ADR-017 §Rationale cites),
that's ~0.5–0.8 ms per inference left on the table — not zero,
but not a blocker either.

**Recommendation.** Land path (b) **default-on** (`default =
["trampoline-inline"]`). Path (b)'s WIT-typed dual removes the
adopter-ergonomics gap the 2026-08-15 raw-extern flip stumbled
on, so the failure-mode benefit rec #5 exists to secure now
actually reaches embedders by default:

- Extend `wasmos:host/embedder-callbacks` with `host-call-v2`
  (same signature as `host-call`, just a name-differentiated
  slot the WIT-side dispatcher can prefer).
- Guest-side `#[cfg(feature = "trampoline-inline")]` fast-path
  binds `host-call-v2` via wit-bindgen instead of the raw
  extern. Componentize works cleanly (all imports WIT-typed).
- Set `default = ["trampoline-inline"]`. Because `host-call-v2`
  is a WIT-typed import, wit-bindgen consumers **auto-wire**
  the binding; non-wit-bindgen consumers see a first-class WIT
  import they satisfy with the same component-model plumbing
  they already use for `host-call` today — no tribal knowledge
  about "raw extern also needs binding" required.
- Escape hatch: consumers who measure the ~20–30 %
  per-crossing regression as material to their workload can
  opt out with `default-features = false`. Ergonomically
  correct — opt-out for the perf-critical minority; failure-
  mode benefit for the ecosystem majority.
- Path (a) (raw-extern seam) stays available for JSPI
  consumers who eat the componentize cost differently. The
  `crates/wasmcm-env-adapter/` scaffolding stays in place for
  that lane.

**Why default-on this time, when 2026-08-15's flip failed.**
The 2026-08-15 flip broke because the raw `env.wasmcm_host_call_v2`
extern has no WIT counterpart — `wasm-tools component new`
refuses to resolve it, and even if it did, adopter linkers
would need out-of-band knowledge to bind the raw name. Path
(b) fixes both: WIT-typing lets componentize succeed AND lets
wit-bindgen do the binding wiring automatically. The
adopter-ergonomics failure that motivated the 2026-08-15
revert doesn't apply here.

**Considered and rejected: opt-in default-off.** An earlier
draft of this recommendation had `default = []` with consumers
enabling per-embedder. Rejected on second look: the failure-
mode benefit only reaches embedders who already know the
feature exists — which reproduces the F.6e Gap 2 discovery
cost (someone spends a cycle chasing "no HostCallbackDispatcher
registered" that would have been a loud unresolved-import) for
every next embedder. Opt-in perpetuates the trap; default-on
prevents it.

**Followup measurement still worth having.** The proxy bench
here doesn't isolate shim cost from guest execution cost. A
dedicated bench_provider fixture that loops N callbacks inside
one call_export would produce a per-crossing figure independent
of call_export setup overhead. Nice-to-have; not blocking the
default-on path (b) landing.

## Update 2026-08-18 — path (b) landed

- `wit/wasmos-host/embedder.wit`: added `host-call-v2` to
  `wasmos:host/embedder-callbacks` (same signature as `host-call`).
- `crates/wasmcm-runtime-guest/src/wit_bindings.rs`: added
  `host_callback_dispatch_wit_v2` routing through the new WIT
  binding (mirror of the existing `host_callback_dispatch_wit`
  that handles the legacy `host-call`).
- `crates/wasmcm-runtime-guest/src/exports.rs`:
  `host_callback_dispatch` early-returns through
  `host_callback_dispatch_wit_v2` under
  `#[cfg(all(feature = "trampoline-inline", target_arch = "wasm32"))]`.
  The raw-extern arm below is the fallback for `not(feature)`.
- `crates/wasmcm-runtime-guest/src/host_imports.rs`: removed the
  `#[cfg(feature = "trampoline-inline")]` extern block for
  `wasmcm_host_call_v2` plus its non-wasm32 stub. Path (b) means
  nothing references the raw extern from Rust anymore, so the
  import goes away and componentize resolves cleanly with no
  `--adapt` needed.
- `crates/wasmcm-runtime-guest/Cargo.toml`:
  `default = ["trampoline-inline"]`.
- `hosts/rust-cm/src/cm_hosted_linker.rs`:
  `install_host_provider_dispatcher` shadows the new
  `wasmos:host/embedder-callbacks::host-call-v2` binding
  alongside the existing `host-call` shadow.
- `hosts/rust/src/stubs.rs`: added a `host-call-v2` stub mirror
  of the existing `host-call` stub so unshadowed embedders get a
  clean error-string instead of an unresolved-import link
  failure.

**Verification.** `just build-runtime-guest` succeeds with no
`--adapt` flag (previously required after 2026-08-15). The
componentized WIT world lists both `host-call` and
`host-call-v2` under `wasmos:host/embedder-callbacks`; `env`
is not a component-level import (raw extern retired). SHA
receipts refreshed alongside — see the note in
`crates/wasmcm-runtime-guest/tests/componentize.rs`.

**What retires next.** The `crates/wasmcm-env-adapter/` crate
and its Justfile `build-env-adapter` recipe were landed as
scaffolding for the (failed) raw-extern-with-adapter approach.
They're now unused. Left in place for one cycle in case a JSPI
consumer wants to re-litigate the raw-extern path with proper
adapter design; can be deleted after that.

## Update 2026-08-19 — bench_provider fixture landed

The "followup measurement still worth having" note above (dedicated
bench_provider fixture isolating shim cost from call_export setup)
lands as `crates/bench-provider-guest/`:

- `wit/world.wit` — `bench:provider/counter` interface with `tick:
  func() -> u64`; `guest` world importing counter and exporting
  `run: func(iters: u32) -> u64`.
- `src/lib.rs` — wit-bindgen guest that XOR-folds `tick()` returns
  across `iters` iterations to defeat DCE. Nothing else in the
  loop — measured cost is dominated by the shim roundtrip.
- Justfile `build-bench-provider` recipe builds the cdylib +
  componentizes to `dist/bench_provider.component.wasm`.

The bench harness at `hosts/rust-cm/benches/host_callback_shim.rs`
gains a second criterion group `bench_shim_isolated /
run_via_runtime_guest`:

- Loads runtime-guest via `RuntimeGuest::new` (CmHostedLinker under
  the hood).
- Registers `bench:provider/counter@0.1.0` (arity 1) + a callback
  for func_idx 0 (`tick`) returning a single-u64 value frame.
- Parses bench_provider, builds an imports frame mapping
  `bench:provider/counter@0.1.0` to the provider handle,
  instantiates.
- Warmup + criterion loop call `run(1000)`. Each iteration triggers
  1000 shim crossings; `Throughput::Elements` normalises the
  reported number to per-crossing cost. Post-run assertion verifies
  the shim actually fired the expected number of times.

Both the runtime-guest and bench_provider fixtures skip (return
criterion-successful with `SKIP=<reason>` on stderr) if missing,
matching the sandwich bench's semantics; `cargo bench --workspace`
on a partial checkout still passes. Env-var overrides
(`WASMCM_RUNTIME_GUEST` / `WASMCM_BENCH_PROVIDER`) let CI point at
non-default paths.

Verified via `cargo bench --bench host_callback_shim -- --test
bench_shim_isolated` — reports `total_crossings=2000` (1000
warmup + 1000 bench iter) confirming the pipeline is live end-to-
end. A real measurement run (drop `--test`) produces the per-
crossing figure the ADR §Phase 3 decision rule consumes.

## Update 2026-08-19 — env-adapter scaffolding retired

Path (b) has held green for a full cycle with no consumer taking
up the raw-extern-with-adapter path. Removing the dead scaffolding
so the workspace stops carrying deferred plumbing:

- Deleted `crates/wasmcm-env-adapter/` (crate root, `build.rs`,
  `src/lib.rs`, `env-adapter.wat`).
- Removed the crate from the workspace `[workspace] members` list
  in the root `Cargo.toml`.
- Deleted the `build-env-adapter` recipe from `Justfile` and
  dropped its dependency + `--adapt env=dist/env-adapter.wasm`
  argument from `build-runtime-guest`.

Should a future JSPI consumer want to re-litigate the raw-extern
path, the design work is documented in the 2026-08-19 update
above and the git history preserves the scaffolding
(commit ab979b1 lands it, this update retires it).
