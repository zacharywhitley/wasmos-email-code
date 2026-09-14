# Phase B — WIT-aware Asyncify fallback backend

## Amendments log

This doc has been revised against the adversarial correctness and
test-coverage reviews in
[design-async-phase-b-critique-correctness.md](./design-async-phase-b-critique-correctness.md)
and [design-async-phase-b-critique-tests.md](./design-async-phase-b-critique-tests.md).
The revisions folded in as of the current version:

**Correctness blockers fixed in the design:**

- §1.1 Reentrancy guard leaks during `await` → new JS-side `inFlight`
  flag replaces the state-based check (see §Runtime driver / Reentrancy).
- §1.2 Aborted-suspend descriptor pointer never reset → `abortAndReset`
  helper reinitialises the descriptor in linear memory on the catch
  path (see §Error propagation).
- §1.3 JSPI `invoke` silently drops `promising` when `WebAssembly.Function`
  is absent → dropped the check; call `promising` unconditionally with a
  structural fallback for JS-closure passthrough (see §JSPI backend).
- §1.4 Single driver bound to primary; composed components broken →
  materialise a per-core-instance driver map; wrap sites are annotated
  with the owning core-instance index (see §Instance binding — driver map).
- §1.5 Wasm64 descriptor layout wrong → reject wasm64 modules at emit
  time in Phase B (see §Wasm64 policy).
- §1.6 Dead `errored` cell → removed; reject path throws directly.
- §1.7 `ex.memory` / `ex.cabi_realloc` unchecked → thread memory /
  realloc export names into `bindInstance`; probe both before use.
- §4.1 Dual-mode compile-loop chicken-and-egg → split into
  `_selectBlob()` (pre-compile, host-only) and per-instance
  `_selectSuspensionBackend(instance)` (post-instantiate).
- §6.1 JSPI-over-Asyncify precedence lockable → added snapshot-test
  guardrail in §Test plan.

**Integration issues corrected in the design:**

- §2.1 `wiring.resolve_core_import_to_wit` doesn't exist → called out
  explicitly as PR 2a work; described the reverse-lookup extension
  `Wiring::core_import_provenance` needs.
- §3.1 wasm-opt crate API name suspect → verify against pinned version
  before landing; shell-out path is the safety net.
- §3.2 Pass order wrong → optimize → asyncify → optimize (two `-O2`
  invocations, not one opt-2-including-asyncify).
- §3.3 `asyncify-imports@` semantics ≠ "instrumentation set" →
  corrected to "imports that may unwind; Binaryen computes the
  transitive closure itself."
- §3.5 Tempfile lifetime → explicit `drop` order documented.

**Test-plan gaps folded into §Test plan:**

- Sync-return fast path, immediate-resolve promise, multi-suspend per
  export, post-rejection reuse, cross-driver reentrancy, descriptor
  overflow, allow-list under-instrumentation-must-trap, precedence
  snapshot, dual-mode both-blobs snapshot, cross-browser gate.
- Cross-browser (Firefox/Safari/Workers) tests gated on env vars;
  simulated non-JSPI on Node is retained as the primary CI signal but
  no longer the ONLY signal.

**Deferred to a follow-up (documented in §Risks):**

- Non-transpile role coverage for Asyncify (Consumer/Implementer) —
  documented as PR 2.5 in §Sequencing.
- Real browser CI matrix — documented as a follow-up under §Test plan.

**PR 4 landed (`feat(async): --async-fallback=dual layout`):**

- Two-blob decision reaffirmed against one-blob-under-Dual — pristine
  and asyncify-transformed bytes ship side-by-side as base64, with a
  pre-compile `_selectBlob()` picker (JSPI globals present → pristine;
  else → transformed) deciding which blob is fed to
  `WebAssembly.compile`. JSPI hosts pay zero Asyncify overhead;
  non-JSPI hosts still get a working suspension backend.
- Transpile role fully wired end-to-end (pristine sidecar + two-blob
  emit + compile-loop ternary + `_activeSuspensionBackend` seam).
- Consumer/Implementer roles degrade with a CLI warning to Asyncify
  semantics (they never own the bytes). RuntimeGuest still hard-errors.
- Snapshot at `tests/expected/9X-jspi-dual/bindings.mjs` locks the
  whole Dual layout byte-for-byte; regenerated via `BLESS=1`.
- The transpile-verb `Dual` arm of `warn_if_fallback_unimplemented`
  is dropped; PR 5 finishes the `generate` verb cleanup.

**2026-08-20 — reconciliation pass against landed PR 3.5 + PR 4 code:**

- §"Runtime driver design" and §"Per-role integration" updated to
  name the caller-facing `SuspensionBackends` frozen export
  (`src/emit/js.rs:249`). The design originally described
  `_SUSPENSION_BACKENDS` as strictly module-internal; PR 3.5a landed
  a `Object.freeze({ jspi, asyncify })` re-export as the supported
  caller entry point, and the emitted error banners advise callers to
  reach for `SuspensionBackends.asyncify.bindInstance` (not
  `_SUSPENSION_BACKENDS.asyncify.bindInstance`).
- §"Instance binding — driver map" now describes the actually-landed
  "façade + implDriver" split (`src/emit/js.rs:805`,
  `src/emit/transpile.rs:4743`). The v1 sketch's for-loop over
  `_instances` was superseded by an object-literal `_driver` façade
  with an eager JSPI path (`new WebAssembly.Suspending(...)` at
  wrap-site time, because imports must be populated BEFORE
  `WebAssembly.instantiate`) and a late-bind Asyncify path via
  `_implDriver` (populated after `WebAssembly.instantiate` yields
  the instance). Per-core-instance driver maps stay design-only;
  transpile bails on multi-instance components at
  `src/emit/transpile.rs:4713`.
- §"JSPI backend" / §"Asyncify backend" / §"Selector" updated to
  call out that the emitted `_invoke` primitive's Asyncify branch
  passes `arguments` as the SECOND parameter to
  `bindInstance(...).invoke(fn, args)` (`src/marshal.rs:483`),
  whereas the JSPI branch composes `bindInstance(...).invoke(fn)`
  then calls the returned promising-wrapper positionally. The
  divergence was PR 3.5a Fix B — Asyncify's `invoke` returns a
  Promise directly rather than a callable, so chaining
  `.apply(null, args)` off a Promise TypeErrors. The v1 sketch's
  single `invoke: (exportFn) => async (...args) => {...}` shape no
  longer holds for both backends.
- §"Problem recap" now annotates that `emit_suspension_guard` no
  longer throws at load time in the Phase-B emitted `.mjs` — it
  emits a comment banner and defers the throw to `_suspend`'s
  lazy-error path when neither backend is available.
- §"wasm-opt integration" / §"Per-role integration" widen the
  documented `emit_instantiate` first-arg list from
  `Module | Promise<Module> | Uint8Array` to
  `Module | Promise<Module> | Uint8Array | ArrayBuffer | Response`
  to match `src/emit/js.rs:764-770` (`Response` routes through
  `WebAssembly.compileStreaming`; `ArrayBuffer` and `Uint8Array`
  route through `WebAssembly.compile`).
- New §"`prepare-asyncify` verb" bullet added under §"Per-role
  integration" — the verb takes `--async-imports` but has NO
  `--async-fallback` flag (Asyncify is implicit; it's the whole
  point of the verb).
- §"Sequencing" and §"Test plan" now cross-reference the four
  companion docs that landed since the v1 sketch:
  `docs/async-caller-guide.md` (public caller surface),
  `docs/async-migration.md` (upgrade path for existing callers),
  `docs/design-async-phase-b-export-autowrap.md` (the follow-up
  design for automatic export wrapping, task #16), and
  `docs/design-async-phase-b-pr6-browser-ci.md` (the deferred
  cross-browser matrix).

## Status

- **State:** design / not started
- **Owner:** TBA
- **Feeds into:** `docs/design.md` §"Async imports" (lines 237–276) and (once landed) `docs/design-async.md`
- **Depends on:** the `_SUSPENSION_BACKENDS` / `_suspend` / `_invoke` registry seam
  and the `--async-fallback` CLI flag introduced by "Phase A"
- **Reality check up front.** The doc `docs/design-async.md` does not yet exist in
  the tree. Nor does `_SUSPENSION_BACKENDS`, `_suspend`, `_invoke`,
  `_selectSuspensionBackend`, the `AsyncFallback` enum, the `--async-fallback`
  flag, or `warn_if_fallback_unimplemented`. What is on `main` today
  (`src/marshal.rs:1-331`, `src/emit/mod.rs:29-42`, `src/emit/js.rs:67-79,1480-1486`,
  `src/emit/transpile.rs:206-211`, `src/main.rs:71-72,150-151`) is a narrower
  JSPI-only seam: `emit_jspi_guard` throws at load time, and `suspending_wrap`
  emits `new WebAssembly.Suspending(...)` around matched imports. Phase B
  therefore introduces the registry primitives *as part of* the fallback
  backend PR series and treats "Phase A" as an in-flight sibling landing in
  the same series (see §"Sequencing"). Where this doc refers to a Phase A
  identifier it means "the identifier we introduce ahead of Phase B in the
  same series."

## Problem recap

Phase A gave the emitter a way to *declare* an async boundary at
`--async-imports`-matched imports: any matched import is wrapped in
`new WebAssembly.Suspending(...)`; the emitted module throws at load time on
any host without `WebAssembly.Suspending` (`src/emit/js.rs:67-79`,
`src/emit/transpile.rs:210`). That is deliberate — the alternative (silently
lowering a returned `Promise` to garbage) is a footgun (see `docs/design.md:257-261`).

> **2026-08-20 amendment.** As of the landed PR 3.5 code the renamed
> `emit_suspension_guard` no longer throws at load time — it emits a
> comment banner into the `.mjs` and defers the actual throw to the
> lazy-error path inside `_suspend` / `_invoke` (`src/marshal.rs:460`),
> which fires only when a suspend is attempted on a host with neither
> JSPI nor an Asyncify backend bundled. The load-time throw described
> above is the pre-Phase-B behaviour; keep that in mind when reading
> the rest of §"Problem recap".

The consequence: today, `--async-imports` shipped code cannot run on
non-JSPI hosts at all. That excludes Safari, older Node, Cloudflare Workers
(as of writing), and the long tail of embedded engines. Phase B provides
the *implementation* behind the registry seam: a WIT-aware Asyncify backend
that transforms the core wasm at emit time and drives suspension from JS,
so a `--async-imports` build can degrade to Asyncify when JSPI is absent
rather than throw.

## Approach

Bind-time detect JSPI first, else drop into an Asyncify driver whose scratch
allocation and unwind/rewind loop is inlined into the emitted module. Use
Binaryen's `--pass-arg=asyncify-imports@<list>` fed from the exact
`AsyncImports` matcher already computed for the JSPI wrap sites — so the
transform instruments only functions that transitively call an
async-flagged import, not the whole module. This is the whole "WIT-aware"
argument: blanket Asyncify pays a +50-70 % size/speed tax across the
program (research report 1 §7, from Emscripten users at
[binaryen#5495](https://github.com/WebAssembly/binaryen/discussions/5495));
narrow WIT-scoped Asyncify against a 1-5-import allow-list is empirically
closer to +10-30 % on component-model guests, because the Canonical-ABI
plumbing does not itself call async imports — only user-flagged ones do.

## The Asyncify contract

Reference: [`binaryen/src/passes/Asyncify.cpp`](https://github.com/WebAssembly/binaryen/blob/main/src/passes/Asyncify.cpp)
and [Kripken 2019](https://kripken.github.io/blog/wasm/2019/07/16/asyncify.html).

### Exported symbols (added by the transform, no imports added)

| Export | Type (wasm32) | Semantics |
|---|---|---|
| `asyncify_start_unwind(ptr: i32)` | `(i32) -> ()` | Begin unwinding; `ptr` = descriptor. Sets state=1. |
| `asyncify_stop_unwind()` | `() -> ()` | Called from JS after wasm returned during unwind, before any other wasm runs. Sets state=0. |
| `asyncify_start_rewind(ptr: i32)` | `(i32) -> ()` | Prepare rewind. Sets state=2. Caller must re-invoke the same export. |
| `asyncify_stop_rewind()` | `() -> ()` | Called from the import wrapper on second entry once execution reaches the suspend site. Sets state=0. |
| `asyncify_get_state() -> i32` | `() -> i32` | 0=Normal, 1=Unwinding, 2=Rewinding. |

Under wasm64 the pointer types are `i64`. `asyncify_get_state` always returns `i32`.

### State machine

`enum State { Normal = 0, Unwinding = 1, Rewinding = 2 }` — three states,
no INT state ([`Asyncify.cpp:373-374`](https://github.com/WebAssembly/binaryen/blob/main/src/passes/Asyncify.cpp)).
Legal transitions:
`0 → 1` on `start_unwind`;
`1 → 0` on `stop_unwind` (must be JS-side, immediately after the outermost
wasm frame returns);
`0 → 2` on `start_rewind`;
`2 → 0` on `stop_rewind` (must be called from *within* the resuming import
wrapper on the second entry).

### Scratch memory region

The pointer passed to `start_unwind` / `start_rewind` addresses a two-field
descriptor in linear memory (`Asyncify.cpp` header, ~line 209):

```
wasm32:    [ ptr+0 :  i32  current_ptr ]
           [ ptr+4 :  i32  end_ptr     ]
           [ ptr+8 : ...   spill area  ]

wasm64:    [ ptr+0 :  i64  current_ptr ]
           [ ptr+8 :  i64  end_ptr     ]
           [ ptr+16: ...   spill area  ]
```

Both fields must be aligned (4 bytes wasm32, 8 wasm64). Overflow (`current > end`)
is detected on the *next* `start_unwind` / `start_rewind` — it traps as
`RuntimeError: unreachable`, so undersized scratch is diagnosed lazily.

Emscripten defaults `ASYNCIFY_STACK_SIZE=4096`; production users routinely
bump to 16–32 KB. Our default: **16 KB**, configurable via `EmitOptions::asyncify_stack_size`.

Allocation: call `cabi_realloc(0, 0, 4, 16 + STACK_SIZE)` once at
instance-bind, and keep the pointer for the lifetime of the instance. Every
wit-component core module already exports `cabi_realloc`, so we do not need
to squat on a hardcoded low-memory range the way `asyncify-wasm` does with
`DATA_ADDR = 16`.

### Allow-list flag

We use `--pass-arg=asyncify-imports@<mod1>.<base1>,<mod2>.<base2>,...` —
the exact-import allow-list. Semantics: only listed imports are assumed to
unwind; every other import is treated as synchronous, and instrumentation is
suppressed everywhere it isn't reachable from a listed import. Wildcards (`*`
suffix per line) are supported (`Asyncify.cpp:220,267`) but not needed —
`AsyncImports::matches` already expands to concrete `(ns, fn)` pairs at emit
time by iterating the module's actual imports.

We deliberately do **not** use `--pass-arg=asyncify-onlylist@...` — that
would require us to compute the transitive-caller set ourselves,
duplicating Binaryen's whole-program analysis for no gain.

We deliberately do **not** enable `--asyncify-ignore-indirect` by default —
component-model guests routinely use indirect calls (function-table dispatch,
resource drop), and mis-classifying one as sync produces silent corruption.
Exposed as an opt-in `EmitOptions::asyncify_ignore_indirect` flag for callers
who have audited their guest.

We always run `-O2` after the transform: unoptimized Asyncify output is
dramatically larger because instrumentation exposes dead branches that only
later passes eliminate (Kripken 2019 §"Overhead").

## Runtime driver design

> **Revised** against `docs/design-async-phase-b-critique-correctness.md`
> — the driver below fixes reentrancy leaks during `await` (§Reentrancy),
> descriptor-pointer resets on abort (§Error propagation), the JSPI
> `promising`-wrap silent-drop (§JSPI backend), the composed-component
> single-driver blocker (§Instance binding — driver map), the wasm64
> layout gap (§Wasm64 policy), the `ex.memory` / `ex.cabi_realloc`
> unchecked accesses (§Instance binding — probing), and the dead
> `errored` cell (§Error propagation).

New constant in `src/marshal.rs` (appended below line 331; **not** merged
into `JS_RUNTIME` so a no-fallback build stays lean). Gated behind
`ctx.options.async_fallback != AsyncFallback::None` at emit time.

> **2026-08-20 amendment — caller-facing surface.** The registry
> constant itself (`_SUSPENSION_BACKENDS`) is module-internal, but
> PR 3.5a also landed a frozen re-export at
> `src/emit/js.rs:249`:
>
> ```js
> export const SuspensionBackends = Object.freeze({
>     jspi:     _SUSPENSION_BACKENDS.jspi,
>     asyncify: _SUSPENSION_BACKENDS.asyncify,
> });
> ```
>
> This is the supported caller entry point for the Implementer role
> (where the outer harness owns the instance and must call
> `SuspensionBackends.asyncify.bindInstance(instance, memName,
> reallocName, stackSize)` before wiring the driver into
> `memoryProvider.driver`). Emitted error messages point at this
> caller-facing name — see `src/emit/js.rs:1101` for the
> `createImportBag(...)` error `"--async-fallback=asyncify was
> configured at generate time; supply memoryProvider.driver (see
> SuspensionBackends.asyncify.bindInstance)"` — not the internal
> `_SUSPENSION_BACKENDS.<backend>.bindInstance` shape the JS snippets
> below use for brevity; and downstream caller documentation in
> `docs/async-caller-guide.md` follows the same convention. Emitted
> only when `matches!(role, Role::Consumer | Role::Implementer)
> && !options.async_imports.is_empty()` (see `src/emit/js.rs:87-90`):
> transpile-role output already owns the instance internally, so no
> caller-visible entry point is required there; and an unconditional
> export would `ReferenceError` at module load when the underlying
> `_SUSPENSION_BACKENDS` constant is not itself inlined.

### JSPI backend

```rust
// src/marshal.rs — appended below current L331.
pub const JS_SUSPENSION_REGISTRY: &str = r#"
// Suspension backend registry. Populated at module load. Backend
// selection happens at `bindInstance` time per core instance (see
// §Instance binding — driver map below); the registry itself is
// module-scope but the returned driver handle is per-instance.
const _SUSPENSION_BACKENDS = { jspi: null, asyncify: null };

// JSPI backend. Instance-agnostic (`WebAssembly.Suspending` doesn't need
// an instance handle; `WebAssembly.promising` binds one export at a time).
if (typeof WebAssembly !== "undefined"
    && typeof WebAssembly.Suspending === "function"
    && typeof WebAssembly.promising === "function") {
    _SUSPENSION_BACKENDS.jspi = {
        isAvailable: (_instance) => true,
        bindInstance: (_instance) => ({
            suspend: (asyncFn) => new WebAssembly.Suspending(asyncFn),
            // invoke(exportFn):
            //   * A raw wasm export is promisable — always wrap.
            //   * A JS closure (a shim we synthesised at emit time) is
            //     not — pass it through so the caller can still `await`
            //     its Promise return.
            // The old feature-check on `WebAssembly.Function` was wrong
            // (§1.3 critique): that constructor is separately-shipped
            // JS-API type; `WebAssembly.promising` accepts a raw wasm
            // export regardless of whether the constructor exists. If we
            // gate on it we silently drop the promising wrap on hosts
            // that ship JSPI without the Function constructor and every
            // suspending export throws `SuspendError`.
            invoke: (exportFn) => {
                // Cheap structural test: raw core exports are functions
                // whose prototype chain includes the JS Function
                // prototype but whose own `[[FunctionKind]]` is native.
                // A JS-authored function has a `.prototype` object; raw
                // wasm exports do not. Fall through to `promising` unless
                // it's clearly a JS closure.
                if (typeof exportFn !== "function") return exportFn;
                if (Object.prototype.hasOwnProperty.call(exportFn, "prototype")) {
                    // JS-authored function: pass through.
                    return exportFn;
                }
                try {
                    return WebAssembly.promising(exportFn);
                } catch {
                    // `promising` rejects anything that isn't a
                    // WebAssembly.Function — fall through unchanged.
                    return exportFn;
                }
            },
        }),
    };
}
"#;
```

### Asyncify backend

A *second* constant, emitted only when the Rust-side transform actually
ran and produced a variant that carries the `asyncify_*` exports (i.e.
`AsyncFallback::Asyncify` or the fallback slot in `Dual`).

> **2026-08-20 amendment — `_invoke` primitive shape divergence.**
> PR 3.5a Fix B split the emitted `_invoke` primitive's JSPI and
> Asyncify branches into two shapes that do *not* share a common
> signature (`src/marshal.rs:483`):
>
> ```js
> function _invoke(exportFn) {
>     const backend = _selectSuspensionBackend(null);
>     if (backend === "none") return exportFn;
>     if (backend === "jspi")
>         return _SUSPENSION_BACKENDS.jspi.bindInstance(null).invoke(exportFn);
>     // Asyncify: bindInstance(...).invoke(fn, args) returns a Promise
>     // directly — cannot chain `.apply(null, args)` off a Promise.
>     return function () {
>         return _SUSPENSION_BACKENDS[backend]
>             .bindInstance(null).invoke(exportFn, arguments);
>     };
> }
> ```
>
> The JSPI branch keeps the v1 sketch's `invoke: (exportFn) => (...args) => …`
> shape — `bindInstance().invoke(fn)` returns a callable that takes
> `args` positionally. The Asyncify branch's `bindInstance().invoke(fn, args)`
> returns a Promise directly and takes `args` as its *second parameter*
> (see `JS_ASYNCIFY_DRIVER` — the driver forwards `exportFn.apply(null, args)`
> internally). A single `invoke: (exportFn) => async (...args) => {...}`
> abstraction cannot cover both without a caller-side wrapper. The
> `_invoke` primitive above IS that wrapper for the transpile-role
> caller path; the per-instance driver façade in `emit_instantiate`
> (`src/emit/js.rs:820-828`) uses the same shape at the wrap-site level.

The driver below is the correctness-critique-revised shape. Departures
from the v1 sketch:

- **`inFlight` flag** — a JS-side boolean set before `asyncify_stop_unwind`
  and cleared only after the successful `asyncify_start_rewind` (or on
  the abort path). Reentrancy checks consult this flag, **not** the
  Asyncify state, because during `await pending` the state is `None`
  but the driver is not idle. Fixes §1.1.
- **Descriptor reset on abort.** On the reject path in `invoke`, if we
  called `start_unwind` we must reset the descriptor's `current_ptr` in
  linear memory before returning — `asyncify_stop_unwind` resets *state*
  but leaves the descriptor pointer where the aborted unwind stopped
  writing. Fixes §1.2.
- **Wasm32 only** — the descriptor layout below assumes 32-bit pointers.
  Wasm64 modules are rejected at emit time (§Wasm64 policy). Fixes §1.5.
- **Memory export name is threaded in** — the driver factory takes the
  export name for `memory` and the export name for the realloc function,
  because guests can use non-default names (`linear_memory`,
  `component_realloc`, etc.). Also probes both are present before use.
  Fixes §1.7.
- **`errored` cell removed** — the reject path throws directly and never
  reaches the rewind site (since Asyncify has no JS-side way to synthesise
  a wasm trap that unwinds into the guest's own error path). The dead
  cell in v1 was a comprehension trap. Fixes §1.6.

```rust
pub const JS_ASYNCIFY_DRIVER: &str = r#"
_SUSPENSION_BACKENDS.asyncify = (() => {
    const State = { None: 0, Unwinding: 1, Rewinding: 2 };
    return {
        // Availability probe is instance-scoped: the same host may hold
        // one instance with `asyncify_*` exports and another without.
        isAvailable: (instance) =>
            typeof instance.exports.asyncify_get_state === "function"
            && typeof instance.exports.asyncify_start_unwind === "function"
            && typeof instance.exports.asyncify_stop_unwind === "function"
            && typeof instance.exports.asyncify_start_rewind === "function"
            && typeof instance.exports.asyncify_stop_rewind === "function",

        // bindInstance takes the instance PLUS the memory/realloc export
        // names the emitter recovered from `detect_primary` — the driver
        // no longer hardcodes `ex.memory` / `ex.cabi_realloc`.
        bindInstance: (instance, memoryName, reallocName, stackSize) => {
            const ex = instance.exports;
            const memory = ex[memoryName];
            const realloc = ex[reallocName];
            if (!memory || typeof memory.buffer !== "object") {
                throw new Error(
                    "wit-js-bindgen asyncify: missing memory export `"
                    + memoryName + "` on instance");
            }
            if (typeof realloc !== "function") {
                throw new Error(
                    "wit-js-bindgen asyncify: missing realloc export `"
                    + reallocName + "` on instance — the Asyncify driver "
                    + "needs a canonical `cabi_realloc`/`realloc` for its "
                    + "scratch region");
            }
            const STACK_SIZE = (stackSize | 0) || (16 * 1024);
            // Wasm32 descriptor: two 4-byte pointer fields, then the
            // spill area. 4-byte alignment.
            const DESC_HDR_BYTES = 8;
            const DATA_ADDR = realloc(0, 0, 4, DESC_HDR_BYTES + STACK_SIZE);
            // Recompute the DataView on every touch — memory.grow detaches
            // any cached buffer view (Emscripten oversight documented in
            // research report 3 §5).
            const view = () => new DataView(memory.buffer);
            const initDescriptor = () => {
                view().setUint32(DATA_ADDR + 0, DATA_ADDR + DESC_HDR_BYTES, true);
                view().setUint32(DATA_ADDR + 4, DATA_ADDR + DESC_HDR_BYTES + STACK_SIZE, true);
            };
            initDescriptor();

            // JS-side single-inflight flag. See §Reentrancy in the doc:
            // during `await pending` in `invoke`, the Asyncify STATE is
            // None but the driver is NOT idle. Every re-entry check
            // consults this flag, not `getState()`.
            let inFlight = false;
            let pending  = undefined;   // one-slot promise cell
            let value    = undefined;   // awaited value for rewind

            const getState = () => ex.asyncify_get_state();

            const abortAndReset = (reason) => {
                // Called from the invoke() catch path. Reset descriptor
                // AND stop_unwind if we're still in Unwinding state so
                // the instance is re-enterable.
                if (getState() === State.Unwinding) {
                    ex.asyncify_stop_unwind();
                }
                initDescriptor();
                pending = undefined;
                value   = undefined;
                inFlight = false;
                throw reason;
            };

            return {
                // suspend(asyncFn): wraps an async JS import.
                //   * First entry (state=None, inFlight=false): call the
                //     impl; if it returns a thenable, start_unwind and
                //     stash the promise.
                //   * Second entry (state=Rewinding, inFlight=true):
                //     stop_rewind and hand the stashed value to wasm.
                suspend: (asyncFn) => (...args) => {
                    const state = getState();
                    if (state === State.Rewinding) {
                        // Second entry — resume the caller with the
                        // awaited value.
                        ex.asyncify_stop_rewind();
                        const v = value;
                        value = undefined;
                        return v;
                    }
                    // Normal state on entry. The reentrancy check uses
                    // the JS flag — not `pending !== undefined` — because
                    // between `pending = undefined` and the `await`'s
                    // microtask resume there is a window where both are
                    // clear and yet the driver is mid-suspend.
                    if (inFlight) {
                        throw new Error(
                            "wit-js-bindgen asyncify: reentrant call while "
                            + "a suspend is in flight — Asyncify is "
                            + "single-inflight per instance; use JSPI or a "
                            + "second instance for concurrent suspenders");
                    }
                    const r = asyncFn(...args);
                    // Sync-return fast path — no unwind if the impl was
                    // synchronous or returned a non-thenable.
                    if (r == null
                        || (typeof r !== "object" && typeof r !== "function")
                        || typeof r.then !== "function") {
                        return r;
                    }
                    // Async — start the unwind and stash the promise.
                    pending = r;
                    ex.asyncify_start_unwind(DATA_ADDR);
                    return undefined;   // wasm is unwinding; return ignored.
                },

                // invoke(exportFn): wraps a wasm export the JS caller
                // will await. Loops through as many suspend/await/rewind
                // cycles as the wasm needs. Sets `inFlight` for the
                // duration of the loop.
                invoke: (exportFn) => async (...args) => {
                    if (inFlight) {
                        throw new Error(
                            "wit-js-bindgen asyncify: cannot enter a new "
                            + "invoke while another suspend is in flight");
                    }
                    let result = exportFn(...args);
                    while (getState() === State.Unwinding) {
                        // Enter the suspend window. `inFlight` MUST be
                        // set BEFORE stop_unwind because stop_unwind
                        // resets state to None and the JS event loop
                        // may re-enter through a microtask before we
                        // reach the await.
                        inFlight = true;
                        ex.asyncify_stop_unwind();
                        const p = pending;
                        pending = undefined;
                        try {
                            value = await p;
                        } catch (e) {
                            abortAndReset(e);   // throws
                        }
                        // start_rewind clears inFlight after the wasm
                        // resumes from the suspend site and the caller
                        // finishes their loop iteration.
                        ex.asyncify_start_rewind(DATA_ADDR);
                        result = exportFn(...args);   // wasm ignores args on rewind
                    }
                    inFlight = false;
                    return result;
                },
            };
        },
    };
})();
"#;
```

### Wasm64 policy

We do not support wasm64 modules under `--async-fallback=asyncify` or
`dual` in Phase B. The descriptor field widths (i32 vs i64), the
argument type of `asyncify_start_unwind` / `start_rewind` (i32 vs i64),
and the BigInt-vs-Number JS argument type all differ. Rather than ship
two driver shapes, we reject at emit time:

```rust
// src/emit/transpile.rs — before the transform pass.
if uses_wasm64(&tree) && ctx.options.async_fallback.needs_asyncify_transform() {
    anyhow::bail!(
        "--async-fallback={} does not support wasm64 modules in Phase B \
         (Asyncify descriptor layout is wasm32-only). File an issue if \
         you need this.",
        ctx.options.async_fallback);
}
```

`uses_wasm64` inspects `MemoryType::memory64` on any core module's memory
section.

### Selector

Selection is per-core-instance (see §Instance binding — driver map
below), not module-scope. The single-instance shape is:

```js
function _selectSuspensionBackend(instance) {
    if (_SUSPENSION_BACKENDS.jspi
        && _SUSPENSION_BACKENDS.jspi.isAvailable(instance)) return "jspi";
    if (_SUSPENSION_BACKENDS.asyncify
        && _SUSPENSION_BACKENDS.asyncify.isAvailable(instance)) return "asyncify";
    return "none";
}
```

**Precedence: JSPI first, Asyncify second, none last.** JSPI is faster and
lower-overhead, so a host that can do both — JSPI-capable Node holding an
Asyncify-transformed module — picks JSPI. The Asyncify variant's
`asyncify_*` exports simply go uncalled; the +10-30 % module size is dead
weight but nothing breaks. The `Dual` file layout (§"wasm-opt integration"
below) exists specifically to avoid paying that dead weight on JSPI hosts
in the first place.

> **§6.1 fix (JSPI-over-Asyncify precedence lock).** The JSPI-first
> precedence must survive a well-meaning "let's alphabetise the backend
> registry" refactor. Enforce with a snapshot test that greps the
> emitted `_selectSuspensionBackend` body for the literal `jspi` branch
> before the `asyncify` branch (see §"Test plan").

> **2026-08-20 amendment.** The transpile-role caller entry point that
> consumes this selector is the emitted `_invoke` primitive
> (`src/marshal.rs:483`) — see §"Asyncify backend" above for the shape
> divergence between the JSPI and Asyncify branches that PR 3.5a Fix B
> introduced. `_selectSuspensionBackend` itself remains a plain
> priority-ordered probe.

### Instance binding — driver map

Composed components have `wiring.total_ci > 1` core instances. Each
core instance produced by `wasm-opt --asyncify` has its **own**
`asyncify_get_state` / `asyncify_start_unwind` exports and its own
scratch region — a driver bound to the primary instance cannot drive
unwinds on a sibling instance whose export ultimately hosts the
async-import consumer. Fixes §1.4.

The emitter therefore materialises a **driver map** — one driver per
core instance that carries asyncify exports — and each wrap site names
the driver by the instance that owns the suspending frame.

```js
// One driver per core instance with asyncify exports.
const _drivers = new Array(_instances.length);
for (let i = 0; i < _instances.length; i++) {
    const inst = _instances[i];
    if (!inst) continue;
    const backend = _selectSuspensionBackend(inst);
    // JSPI is always available; Asyncify requires per-instance probing.
    _drivers[i] = _SUSPENSION_BACKENDS[backend]
        .bindInstance(inst, _memoryName[i], _reallocName[i], _stackSize);
}
```

`_memoryName[i]` / `_reallocName[i]` come from the emitter's
`detect_primary`-style scan against each core instance's own export
list. For the single-instance shape (`--role consumer` /
`--role implementer`, and single-core transpile fixtures), this
degenerates to `_drivers[0]` with the primary instance's memory /
realloc export names.

> **2026-08-20 amendment — "façade + implDriver" split as landed.**
> The v1 sketch above shows a single for-loop over `_instances` that
> materialises `_drivers[i]` *after* `WebAssembly.instantiate` returns
> — that shape is impossible for the JSPI backend, because JSPI's
> `WebAssembly.Suspending` wrap must be **installed on imports
> BEFORE `WebAssembly.instantiate` sees them** (the wrap has to be
> visible to the module link step). PR 3.5a therefore landed a
> different structure at `src/emit/js.rs:805` and mirrored at
> `src/emit/transpile.rs:4743`:
>
> ```js
> let _implDriver;                                // late-bound below
> const _driver = {
>     suspend: (asyncFn) => {
>         if (_SUSPENSION_BACKENDS.jspi)
>             return new WebAssembly.Suspending(asyncFn);      // eager
>         return function () {                                  // late-bind
>             return _implDriver.suspend(asyncFn).apply(null, arguments);
>         };
>     },
>     invoke: (exportFn) => {
>         if (_SUSPENSION_BACKENDS.jspi)
>             return _SUSPENSION_BACKENDS.jspi.bindInstance(null).invoke(exportFn);
>         return function () {
>             return _implDriver.invoke(exportFn, arguments);
>         };
>     },
>     abortAndReset: () => { if (_implDriver) _implDriver.abortAndReset(); },
> };
> // ... wrap sites use _driver.suspend(fn) HERE ...
> const _instance = (await WebAssembly.instantiate(mod, _wasmImports)).instance;
> // ... now the Asyncify driver can be bound against the concrete instance:
> if (!_SUSPENSION_BACKENDS.jspi) {
>     _implDriver = _SUSPENSION_BACKENDS.asyncify.bindInstance(
>         _instance, _memoryName, _reallocName, _stackSize);
> }
> ```
>
> Two backend paths, one façade:
>
> - **JSPI**: `_driver.suspend(fn)` synchronously constructs
>   `new WebAssembly.Suspending(fn)` at wrap-site time — instance-agnostic,
>   satisfies the "before instantiate" constraint. `_driver.invoke(fn)`
>   binds a null instance and forwards to `_SUSPENSION_BACKENDS.jspi.bindInstance(null).invoke(fn)`.
> - **Asyncify**: `_driver.suspend(fn)` returns a *late-bind arrow* whose
>   body consults `_implDriver` — populated only after
>   `WebAssembly.instantiate` yields the concrete instance. The wrap-site
>   emit stays a single string across all three backends because the
>   Asyncify state machine runs inside the closure.
>
> **Per-core-instance driver maps stay design-only.** The
> multi-instance path from the sketch above (`_drivers = new Array(...)`)
> is not implemented — `src/emit/transpile.rs:4713` bails loudly with
> "unimplemented — `--async-imports` with multi-instance components
> (%d real core-module instantiations) requires the Phase B PR 4
> per-instance driver map (`_drivers[i]`)." The canonical single-
> instance fixture is `99-jspi-async-import` (one $env `FromExports`
> bag + one $app real instance = `Instantiate` count 1 even though
> `total_ci` == 2). A future PR that lifts the bail into a real
> driver map would restore the `_drivers[i]`-per-instance shape from
> the sketch.

**Which driver does each wrap site name?** The emitter must annotate
every `_suspend`-wrap site with the global core-instance index whose
`asyncify_start_unwind` this suspension will ultimately touch. That
index is a *new* piece of information the wiring extractor does not
currently compute — see §"Allow-list derivation" below for the closely
related WIT-import → core-instance-index resolution work
(`wiring.resolve_core_import_to_wit`).

Emit shape becomes:

```rust
pub(crate) fn suspending_wrap(driver_ci: Option<u32>) -> (String, &'static str) {
    match driver_ci {
        Some(ci) => (format!("_drivers[{ci}].suspend("), ")"),
        None => (String::new(), ""),
    }
}
```

Every `WebAssembly.promising(_exportFn)` becomes `_drivers[i].invoke(_exportFn)`
where `i` is the core-instance index that hosts `_exportFn`.

### Reentrancy

Enforced by the JS-side `inFlight` flag inside the Asyncify driver (not
by `pending !== undefined` — that flag is briefly clear during `await`
and would let a microtask re-enter). Every `suspend()` call and every
`invoke()` call checks `inFlight` on entry; a violation throws
synchronously with a message pointing at JSPI or a second instance.

Rationale from research report 3 §7: a second unwind against a single
instance shares the descriptor and the per-function static spill
offsets — the second unwind overwrites the first's save slots and the
first rewind reads garbage. The failure mode is silent corruption; the
mitigation is the sync throw.

**Event-handler footgun:** while a suspend is pending, browser events
and `.then` callbacks can still fire and re-enter the module. The
`inFlight` guard converts that from silent corruption to a synchronous
throw. Document in the emitted module's docstring.

**Cross-driver reentrancy across composed instances** is allowed — each
core instance has its own driver, its own `inFlight` cell, and its own
scratch region, so two instances can suspend concurrently without
descriptor collision.

### Error propagation

Match `asyncify-wasm`'s shape (research report 3 §8): when the pending
promise rejects, do **not** attempt a rewind. `abortAndReset` (in the
driver above) does three things:

1. If state is still `Unwinding`, call `asyncify_stop_unwind()` so the
   instance is legal to re-enter.
2. Rewrite the descriptor header to its initial `[DATA_ADDR + 8,
   DATA_ADDR + 8 + STACK_SIZE]` values — `asyncify_stop_unwind` resets
   *state*, not the descriptor's `current_ptr` field. Without this
   reset, the *N*th suspending call after an abort trips
   `RuntimeError: unreachable` when the leftover `current_ptr` runs off
   the end of a freshly-started unwind. Fixes §1.2.
3. Clear `pending`, `value`, and `inFlight`, then re-throw so the JS
   caller sees a rejected Promise.

Rationale: Asyncify has no equivalent of JSPI's automatic
promise-reject → wasm-trap plumbing (we cannot fabricate a trap from JS
land), and we cannot assume the guest was compiled with C++/Rust
exceptions. Rejecting at the JS boundary matches what a JSPI caller
would see if the guest had not caught the trap.

The v1 sketch's `errored` cell — set on the reject path, consumed at
the rewind site — was dead code: we never call `start_rewind` on the
abort path so the rewind-site reader is unreachable. Removed. Fixes §1.6.

## wasm-opt integration

**Strategy:** Rust-side, `wasm-opt` crate, feature-gated. Reasons over the
two rejected alternatives (research report 2 §1):

- $PATH lookup (option a) breaks CI reliability and is hostile to Windows;
  we still support it as an opt-in escape hatch (see below).
- Per-triple vendored binaries (option b) doubles our release-matrix work
  and adds ~10 MB per triple to release artifacts.

**Crate:** [`wasm-opt`](https://crates.io/crates/wasm-opt) v0.116.1 (2024-03-31),
MIT OR Apache-2.0 bindings, wraps Binaryen 116 (Apache-2.0 WITH
LLVM-exception; both licenses compatible with wit-js-bindgen's
Apache-2.0). Static linkage via `cxx`; no cmake required; C++17 toolchain
required.

**Cargo shape:**

```toml
[features]
default = []
asyncify = ["dep:wasm-opt"]

[dependencies]
wasm-opt = { version = "0.116", optional = true, default-features = false }
# default-features = false drops the crate's `dwarf` feature — we do not
# need LLVM DWARF sourcemap rewriting, and dropping it shortens the sys
# build and sidesteps the LLVM linkage warning documented in the crate.
```

**No `build.rs`** changes in wit-js-bindgen itself. The C++ build lives
inside `wasm-opt-sys` and only fires when the feature is enabled. First
clean build with the feature on: ~60 s wall-clock. Feature off: no cost.

**Rust integration point.** `src/emit/transpile.rs` — the transpile role
is the *only* one that owns the wasm bytes at emit time; consumer and
implementer roles do not, and defer to their caller. The transform runs
between `walk` (`src/emit/transpile.rs:146-147`) and
`emit_module_byte_blobs` (`src/emit/transpile.rs:3207-3233`):

```rust
// src/emit/transpile.rs — new pass, added between L170 and L214.
// Requires L146 to become `let mut tree = walk(component_bytes)?;`.
#[cfg(feature = "asyncify")]
if ctx.options.async_fallback.needs_asyncify_transform() {
    let async_names = crate::emit::asyncify::onlylist_from_wiring(
        &ctx, &tree, &wiring, &ctx.options.async_imports)?;
    for m in tree.core_modules.iter_mut() {
        m.bytes = crate::emit::asyncify::transform_bytes(
            &m.bytes, &async_names, &ctx.options)?;
    }
}
#[cfg(not(feature = "asyncify"))]
if ctx.options.async_fallback.needs_asyncify_transform() {
    anyhow::bail!(
        "--async-fallback={} requires the `asyncify` cargo feature — \
         rebuild with `cargo install wit-js-bindgen --features asyncify` \
         (or set WIT_JS_BINDGEN_WASM_OPT=path/to/wasm-opt to shell out)",
        ctx.options.async_fallback);
}
```

**Transform implementation** (new file `src/emit/asyncify.rs`):

> **Revised** against §3.1, §3.2, §3.3, §3.5 of the correctness critique:
> the crate API method is `add_pass_arg` (not `set_pass_arg`); the
> pass order must be *optimize → asyncify → optimize*, not
> *opt2-including-asyncify*, so the pre-pass shrinks the input and the
> post-pass cleans up the instrumentation's dead branches; the
> `asyncify-imports@` list identifies which imports may unwind (Binaryen
> then computes the transitive-caller closure itself), not "the exhaustive
> set of functions to instrument"; and the tempfiles must be kept
> in-scope until after the read to survive their `Drop` on Windows and
> to avoid a race with the OS on close-then-read.

```rust
use anyhow::{Context, Result};
use tempfile::NamedTempFile;

pub fn transform_bytes(
    bytes: &[u8],
    async_imports: &[String],   // "mod.field" entries
    opts: &crate::emit::EmitOptions,
) -> Result<Vec<u8>> {
    // Prefer the crate's escape hatch (WIT_JS_BINDGEN_WASM_OPT) when set,
    // so CI runners without a C++ toolchain can shell out to a system
    // wasm-opt without rebuilding.
    if let Ok(bin) = std::env::var("WIT_JS_BINDGEN_WASM_OPT") {
        return transform_via_shell(&bin, bytes, async_imports, opts);
    }
    transform_via_crate(bytes, async_imports, opts)
}

#[cfg(feature = "asyncify")]
fn transform_via_crate(
    bytes: &[u8],
    async_imports: &[String],
    opts: &crate::emit::EmitOptions,
) -> Result<Vec<u8>> {
    use wasm_opt::{OptimizationOptions, Pass};

    // The wasm-opt crate accepts file paths only. Keep both handles in
    // scope until after we read — dropping `outp` while wasm-opt still
    // holds it open trips Windows sharing-violations; dropping `inp`
    // before `run` reads it races on the same platform.
    let mut inp = NamedTempFile::new().context("asyncify: tempfile in")?;
    std::io::Write::write_all(&mut inp, bytes).context("asyncify: write in")?;
    let outp = NamedTempFile::new().context("asyncify: tempfile out")?;

    // Pipeline order (§3.2 critique): optimize the input first so dead
    // code doesn't get instrumented; run Asyncify; optimize the output
    // to prune the newly-exposed dead branches. `new_opt_level_2` alone
    // schedules opt-2 passes BEFORE Asyncify only, which leaves the
    // post-instrumentation cleanup off the table.
    let mut o = OptimizationOptions::new_opt_level_2();
    // Insert Asyncify AFTER the existing opt-2 pass list; a subsequent
    // manual opt round is appended below.
    o.add_pass(Pass::Asyncify);

    // Allow-list: exact-import (§3.3 critique) — this argument tells
    // Binaryen WHICH IMPORTS may unwind; Binaryen then computes the
    // transitive-caller instrumentation set itself. It is not a
    // whole-function allow-list. `asyncify-imports@` accepts a
    // comma-separated list of `mod.field` (both fully qualified) OR
    // trailing-* wildcards. We pass concrete entries — the wiring pass
    // already expanded WIT wildcards to concrete (mod, field) tuples.
    o.add_pass_arg("asyncify-imports", &async_imports.join(","));

    if opts.asyncify_ignore_indirect {
        // Opt-in only. Default OFF because component-model guests
        // routinely use indirect calls (function-table dispatch,
        // resource drop) and mis-classifying one is silent corruption.
        o.add_pass_arg("asyncify-ignore-indirect", "");
    }

    o.run(inp.path(), outp.path())
        .context("asyncify: wasm-opt --asyncify failed")?;

    // Post-pass: a fresh -O2 to clean up the instrumentation's dead
    // branches. Empirically ~15-25 % of the size cost comes from
    // uncleared dead paths the Asyncify pass exposes. Run against the
    // asyncify output; another tempfile round.
    let outp2 = NamedTempFile::new().context("asyncify: tempfile out2")?;
    let mut opt2 = OptimizationOptions::new_opt_level_2();
    opt2.run(outp.path(), outp2.path())
        .context("asyncify: post-asyncify -O2 failed")?;

    let bytes = std::fs::read(outp2.path()).context("asyncify: read out2")?;
    drop(inp);   // explicit — keep both handles alive until now
    drop(outp);
    drop(outp2);
    Ok(bytes)
}

#[cfg(not(feature = "asyncify"))]
fn transform_via_crate(_: &[u8], _: &[String], _: &crate::emit::EmitOptions) -> Result<Vec<u8>> {
    anyhow::bail!(
        "--async-fallback requires the `asyncify` cargo feature — \
         rebuild with `cargo install wit-js-bindgen --features asyncify`, \
         or set WIT_JS_BINDGEN_WASM_OPT=path/to/wasm-opt to shell out to \
         a system Binaryen install")
}

// Shell-out path — identical CLI, no feature gate.
fn transform_via_shell(
    bin: &str, bytes: &[u8],
    async_imports: &[String], opts: &crate::emit::EmitOptions,
) -> Result<Vec<u8>> {
    let mut inp  = NamedTempFile::new()?;
    std::io::Write::write_all(&mut inp, bytes)?;
    let outp = NamedTempFile::new()?;
    let mut cmd = std::process::Command::new(bin);
    cmd.arg(inp.path())
       .arg("-o").arg(outp.path())
       .arg("-O2")   // pre-pass
       .arg("--asyncify")
       .arg(format!("--pass-arg=asyncify-imports@{}", async_imports.join(",")));
    if opts.asyncify_ignore_indirect {
        cmd.arg("--pass-arg=asyncify-ignore-indirect");
    }
    // Post-pass -O2 as a second invocation for parity with the crate path.
    let s1 = cmd.status().with_context(|| format!("failed to spawn {bin}"))?;
    anyhow::ensure!(s1.success(), "wasm-opt asyncify exited with {s1}");
    let s2 = std::process::Command::new(bin)
        .arg(outp.path()).arg("-o").arg(outp.path()).arg("-O2")
        .status().context("failed to spawn wasm-opt for post-pass")?;
    anyhow::ensure!(s2.success(), "wasm-opt post-pass -O2 exited with {s2}");
    let bytes = std::fs::read(outp.path())?;
    drop(inp); drop(outp);
    Ok(bytes)
}
```

**Crate-API sanity note (§3.1).** The correctness reviewer flagged the
method name `set_pass_arg` as possibly wrong — the current `wasm-opt`
crate (as of v0.116) exposes `add_pass_arg`. Verify against the version
we actually pin before landing PR 2, and adjust the snippet above if
Binaryen renamed. If the API differs materially, prefer the shell-out
path as the primary strategy and keep the crate path behind a
best-effort feature.

**Escape hatch for CI.** If a Binaryen release regresses or the C++ toolchain
is unavailable in a CI runner, honour `$WIT_JS_BINDGEN_WASM_OPT` — a path
to an installed `wasm-opt` binary — and shell out via
`std::process::Command`. Preserves the CLI surface with zero-cost fallback.
Implement as a second branch inside `transform_bytes`.

**Consumer / Implementer roles.** These never see the bytes. Two options
weighed (research report 2 §4a, report 4 §1a):

- Emit an `asyncifyBytes(bytes)` helper that runs Binaryen at load time
  (JS side, ~4 MB `binaryen.js` bundle) — rejected: fat runtime for a
  feature most users won't hit.
- Doc-block on `instantiate()` saying "if you want the fallback, run
  `wasm-opt --asyncify --pass-arg=asyncify-imports@<list>` on the module
  yourself" — chosen. Include the exact allow-list in the docstring.

Additionally, `emit_instantiate`'s first parameter is loosened to accept
`Module | Promise<Module> | Uint8Array` — when `_selectSuspensionBackend`
picks `"asyncify"` and the caller passed a Module the runtime already
knows lacks the `asyncify_*` exports, throw a clear
"Consumer mode requires an Asyncify-transformed module — either run wasm-opt
yourself or use `--role transpile` which does it for you." (see §"Per-role
integration/Consumer" for the exact splice.)

## Allow-list derivation

Two mappings need reconciling:

1. **WIT-space, from `AsyncImports`.** `matches(ns, fn_name)` where
   `ns` is `"pkg:name/iface[@ver]"` or `"$root"`.
   (`src/emit/async_imports.rs:60-68`.)
2. **Core-wasm-space, needed by Binaryen.**
   `<import-module-name>.<import-field-name>` strings, exactly as they
   appear in each core module's import section.

For jco-decomposed cores, the two are structurally identical: the core
import module-name is the WIT interface literal (`wasmos:host/http@0.1.0`)
and the field is the WIT function name (`fetch`). For freestanding
(`$root`) imports the core module-name is either `"$root"` or the
component's chosen ns (hand-authored fixtures use `"env"` — see
`tests/fixtures/wat/99-jspi-async-import.wat:35`), so we cannot assume it.

**Derivation.** New helper `onlylist_from_wiring` in
`src/emit/asyncify.rs`, called after `extract_wiring`
(`src/emit/transpile.rs:264-299`) and before the transform pass:

```rust
pub fn onlylist_from_wiring(
    ctx: &Ctx<'_>,
    tree: &ComponentTree,
    wiring: &Wiring,
    matcher: &AsyncImports,
) -> Result<Vec<String>> {
    let mut out = std::collections::BTreeSet::new();
    for m in &tree.core_modules {
        // Re-parse the core module's import section via wasmparser —
        // same primitive already used by extract_wiring around L866+ of
        // transpile.rs. We need the raw (module, field) strings.
        for (imp_mod, imp_field) in parse_core_imports(&m.bytes)? {
            // Resolve (imp_mod, imp_field) back to a WIT-side
            // (iface_ns, fn_name) via the wiring's canon-lower chain.
            let Some((wit_ns, wit_fn)) =
                wiring.resolve_core_import_to_wit(&m.component_path,
                                                  m.index_in_component,
                                                  &imp_mod, &imp_field)
            else { continue };
            if matcher.matches(&wit_ns, &wit_fn) {
                out.insert(format!("{imp_mod}.{imp_field}"));
            }
        }
    }
    Ok(out.into_iter().collect())
}
```

`wiring.resolve_core_import_to_wit` is new. It piggybacks off the already-
extracted `Wiring` (`src/emit/transpile.rs:264-299`) — its `core_instances`
(L529), `canon_functions`, `core_func_provenance`, `comp_func_provenance`
fields already model the alias / canon-lower chain from a core import back
to a WIT-declared component import.

> **§2.1 correctness-critique note (INTEGRATION-BLOCKER).** The helper
> `wiring.resolve_core_import_to_wit` does not exist and is non-trivial
> to derive. The current wiring extractor tracks the outbound direction
> (component-func → canon-lower → core-import) as `core_func_provenance`;
> the *reverse* lookup (core-import → component-func → WIT interface
> namespace + function name) is what the onlylist derivation needs, and
> that walk has to (a) trace `FromExports` bags and multi-hop aliases
> (§2.2), (b) handle wac-plugged compositions where the "importing" core
> instance's imports are wired through several component instances
> before reaching the top-level WIT import, and (c) survive re-exports
> across nested-component boundaries. Concretely: PR 2 has to extend
> `Wiring` with a `core_import_provenance: HashMap<(comp_path, core_inst_idx,
> imp_mod, imp_field), (wit_ns, wit_fn)>` computed during
> `extract_wiring`, then `resolve_core_import_to_wit` becomes a hashmap
> lookup. This is a real body of work — scope PR 2 accordingly, or
> split the onlylist-derivation code into its own PR (2a) that lands
> first with a fixture-driven test suite.

> **§2.3 wildcard over-emission.** The wildcard iface matcher expands
> to every declared function on that iface — but a *non-canon-lowered*
> import (rare but observed with wac-plug custom adapters) may appear
> in a core module's imports under a name the wiring extractor does not
> map to a WIT function. The onlylist emits only imports the reverse
> lookup succeeds on, so the fail-mode is quiet under-emission, not
> silent-corruption — but log a diagnostic (`eprintln!` behind
> `WIT_JS_BINDGEN_LOG`) when the reverse lookup fails against a
> wildcard-matched core-side name so users can spot missed cases.

> **§2.4 core-module-name convention.** Fixtures use `env` (hand-authored
> wat), jco-emitted cores use `$root` / the WIT interface literal, and
> real-world composed components vary. The onlylist emits whatever the
> core import ACTUALLY named — Binaryen matches literal `mod.field`
> strings — so as long as `resolve_core_import_to_wit` returns a hit,
> the wire name propagates verbatim. Test on all three shapes in PR 2a.

### Edge cases

- **Wildcard interface** (`--async-imports 'wasmos:host/http@0.1.0'`).
  `AsyncImports.matches` returns `true` for every function on the ns; the
  loop above emits one `<mod>.<fn>` entry per import found on that ns in
  the actual core module. No Binaryen wildcard is used — we prefer
  concrete entries so the transformed module is byte-stable.

- **Resource methods** (`[method]session.run`). In WIT these are stored
  under the enclosing interface; the core-side import name is
  `[method]session.run` (jco's `wasmparser`-lowered convention). Both the
  matcher and the parsed core import see the same string, so no special
  handling — the mapping is by exact string equality.

- **World-freestanding imports** (`--async-imports 'log'`).
  `AsyncImports` stores these under `world_fns` and `matches("$root", "log")`
  returns true. The core module-name observed on the wire is usually
  `"$root"` (jco convention) or `"env"` (hand-authored fixtures). The
  onlylist emits whatever the core import actually named — `"env.log"`
  or `"$root.log"` — because Binaryen matches on the exact strings.

- **Import not present in this core module.** `matches` may hit a spec
  the fixture doesn't actually import. The onlylist loop only emits
  entries for imports it *finds* in the module's import section, so
  a fixture-drift matcher is a no-op. Same fail-soft discipline as the
  current JSPI wrap site.

## Per-role integration

### `Role::Consumer` — `src/emit/js.rs:577-746`

- **L578 (`emit_instantiate` signature):** loosen the first parameter's
  accepted shape from `Module | Promise<Module>` to
  `Module | Promise<Module> | Uint8Array | ArrayBuffer | Response`. Delegate
  to a new `_resolveModuleForBackend(module)` in `src/marshal.rs` that
  compiles bytes-shaped inputs and throws a clear error when the selected
  backend is `"asyncify"` but the module lacks the `asyncify_*` exports.
  > **2026-08-20 amendment (matches landed code).** The widened
  > accepted list is now emitted at `src/emit/js.rs:764-770` when
  > `!options.async_imports.is_empty()`: `Response` routes through
  > `WebAssembly.compileStreaming(module)`, `Uint8Array` and
  > `ArrayBuffer` route through `WebAssembly.compile(module)`, and
  > everything else falls through to the existing
  > `_resolveModule(module)` (which handles `Module` and
  > `Promise<Module>`). Under the empty-`async_imports` path the
  > emit stays byte-invariant and only calls `_resolveModule`. The
  > "asyncify exports missing" clear-error is currently a synchronous
  > throw inside `bindInstance` (see `src/marshal.rs::JS_ASYNCIFY_DRIVER`
  > memory-name-missing / realloc-missing branches), not a
  > `_resolveModuleForBackend`-level check.
- **After `WebAssembly.instantiate(...)`:** insert
  ```js
  const _driver = _SUSPENSION_BACKENDS[_selectSuspensionBackend(_instance)]
                      .bindInstance(_instance);
  ```
- **Wrap-site refactors:** L594, L610, L1154, L1200, L1232 —
  `suspending_wrap(jspi)` becomes `suspending_wrap(async_matched)` and
  emits `_driver.suspend(`. No change to the `close` side.
- **L67-79 (`emit_jspi_guard`):** rename to `emit_suspension_guard`, take
  `&EmitOptions`; branch text per `async_fallback` (§"CLI + emission surface"
  below).

### `Role::Implementer` — `src/emit/js.rs:748-842`

- **Contract extension.** `memoryProvider` (L755-761) — the existing
  "reach into the instance from outside" seam — gains the driver:
  ```
  memoryProvider = {
      memory(): WebAssembly.Memory,
      realloc(...),
      driver: ReturnType<typeof bindInstance>,   // NEW: required when async_fallback != None
  }
  ```
  Rationale (research report 4 §1b): `memoryProvider` is already the
  convention for "the outer harness owns the instance and hands us the
  hooks we need." Adding one more field is cheaper than a second bag
  argument.
- **Wrap-site refactors:** L787, L812 — same `_driver.suspend(...)` shape;
  reach the driver through `memoryProvider.driver`.

### `Role::RuntimeGuest` — `src/emit/runtime_guest.rs`

**Deferred to Phase C.** The runtime-guest driver already speaks its own
byte-frame codec via `driver.callExport(instanceHandle, name, argFrame)`
(`src/emit/runtime_guest.rs:5-20`) — async behaviour there is a property of
the driver, not of a wasm import wrapper. Compose the existing deferral
comment (`src/emit/runtime_guest.rs:41-43`) into an explicit
`unreachable!("Role::RuntimeGuest does not participate in --async-fallback \
yet — tracked in docs/design-async-phase-b.md §Per-role")` at whatever code
path first consults `ctx.options.async_fallback` in this file. Matches how
`src/emit/js.rs:55-57` already rejects the role.

### `prepare-asyncify` verb — `src/main.rs`

> **2026-08-20 addition (landed).** The `prepare-asyncify` verb runs
> the Asyncify byte-rewrite in place against an externally-supplied
> `.wasm` (component or raw core module), for use with a
> Consumer- / Implementer-role `.mjs` produced by the `generate` verb.
> The verb accepts `--async-imports` (same grammar as `generate` /
> `transpile`), plus `--asyncify-stack-size` and
> `--asyncify-ignore-indirect` as forwarding placeholders. It has
> **no `--async-fallback` flag** — Asyncify is implicit; supplying
> the verb *is* the fallback choice, and there is no "prepare
> without Asyncify" mode. The output is byte-identical to the input
> when the `async_imports` spec list is empty (fail-soft discipline
> parallel to the `transpile` verb's empty-spec no-op). Requires the
> `asyncify` cargo feature OR `WIT_JS_BINDGEN_WASM_OPT=<path>` on
> the environment (matches the transpile-role transform path). See
> `docs/async-caller-guide.md` §6 "`prepare-asyncify` — for Consumer /
> Implementer ownership" for the intended caller workflow.

### Transpile — `src/emit/transpile.rs`

The only role that owns the bytes. Four splice points:

- **L146:** `let tree = walk(...)?` → `let mut tree = walk(...)?` (needed for
  the in-place byte rewrite; no downstream `&tree` borrow conflicts).
- **Between L170 and L214:** the transform pass shown in
  §"wasm-opt integration" above.
- **L203:** unconditional `out.push_str(JS_RUNTIME)` stays; add
  conditional `out.push_str(JS_SUSPENSION_REGISTRY)` when
  `async_fallback != None`, and further conditional
  `out.push_str(JS_ASYNCIFY_DRIVER)` when `async_fallback ∈ {Asyncify, Dual}`.
- **L210:** `emit_jspi_guard` → `emit_suspension_guard` (as above).
- **L3207-3233 (`emit_module_byte_blobs`):** for `Dual` mode, emit both
  variants under distinct idents (§"CLI + emission surface" below).
- **L3292, L3311 (wrap sites):** `suspending_wrap(jspi)` →
  `_driver.suspend(...)` shape (as above). `_driver` in transpile is a
  module-scope `let _driver` initialized inside `instantiate()` after the
  root instance is ready — matches the existing `_instances[0]` shape.
- **L5199-5268 (`emit_deferred_starts`):** replace the two-branch
  `jspi ? WebAssembly.promising(_startFn) : _startFn` (L5257-5260) with a
  single `_driver.invoke(_startFn)`. `_driver.invoke` already handles the
  JS-vs-wasm-Function check inside JSPI's backend entry (see the JSPI
  backend sketch in §"Runtime driver design"), so the JSPI path stays
  byte-identical to today; the Asyncify path gets the unwind/rewind loop.

## CLI + emission surface

### `src/emit/mod.rs`

Add alongside `auto_alias_wasi` at L41:

```rust
pub async_fallback: AsyncFallback,
pub asyncify_stack_size: usize,          // default 16 KiB
pub asyncify_ignore_indirect: bool,      // default false
```

New enum at L30:

```rust
#[derive(Debug, Default, Clone, Copy, Eq, PartialEq)]
pub enum AsyncFallback {
    #[default] None,       // Phase A behaviour: JSPI only, fail loud on non-JSPI hosts.
    Asyncify,              // JSPI first, else Asyncify driver.
    Dual,                  // Same as Asyncify, plus a JSPI-only variant of the
                           // module blob shipped side-by-side for zero-overhead
                           // JSPI. Transpile role only.
}
impl AsyncFallback {
    pub fn needs_asyncify_transform(self) -> bool { matches!(self, Self::Asyncify | Self::Dual) }
    pub fn ships_both_module_variants(self) -> bool { self == Self::Dual }
}
impl std::fmt::Display for AsyncFallback { /* "none" | "asyncify" | "dual" */ }
```

Every `EmitOptions` struct literal in the tree gets the new fields — sites
today: `src/main.rs:178-181`, `src/main.rs:224-227`, `tests/jspi.rs:37-40`,
`tests/jspi.rs:77-80`, plus any transpile-side literal.

### `src/main.rs`

New flag on both `generate` (L71-72) and `transpile` (L150-151) verbs:

```rust
/// Fallback for hosts without JSPI. `none` (default) preserves the
/// Phase A "fail loud" contract. `asyncify` transforms the core wasm
/// with Binaryen's Asyncify pass so a runtime-driver inlined in the
/// emitted `.mjs` can suspend from JS. `dual` emits both variants
/// side-by-side in one `.mjs` (transpile only) so JSPI-capable hosts
/// pay no Asyncify overhead.
///
/// Requires `--features asyncify` at build time. Without it, using
/// `asyncify`/`dual` errors with a build-hint message.
#[arg(long = "async-fallback", value_parser = ["none", "asyncify", "dual"], default_value = "none")]
async_fallback: String,
```

Wire into `EmitOptions` at both call sites (L178-181, L224-227) via a
`match args.async_fallback.as_str() { ... }` conversion helper.

`warn_if_fallback_unimplemented` does not exist today; if it lands as part
of Phase A, its removal is the last commit of the Phase B PR series — the
"real path" is now the branches added above.

`emit_async_fallback_notice` does not exist today either; when it lands
(as a comment at the top of the emitted `.mjs`), Phase B's version keeps
it as an empty comment when the driver is bundled inline (`Asyncify` /
`Dual`) and preserves whatever pre-Phase-B stub text applies otherwise.

### `--async-fallback=dual` file layout

**Chosen: Layout B (single `.mjs`, two module blobs inline)** for the
transpile role. **Rejected: Layout A (two files + loader)**.

Justification vs. research report 2's Layout A recommendation: report 2
argued Layout A on file-size grounds — Dual doubles the base64 blob per
module. Report 4 counter-argued Layout B on the "transpile role's
self-contained single-file invariant" grounds. **Layout B wins for
transpile only**, on the same grounds as jco-parity: the transpile CLI's
single hard promise is "one `.mjs`, no companion files, no dynamic
imports, works everywhere." Breaking that invariant to save a base64 blob
is a bad trade; users who care about size use `Asyncify` mode alone (which
skips the JSPI-native variant entirely) or `None` mode plus their own
Asyncify build step.

**Emit shape**, `src/emit/transpile.rs:3207-3233`:

```rust
fn emit_module_byte_blobs(tree: &ComponentTree,
                          async_fallback: AsyncFallback,
                          asyncified: &HashMap<ModuleKey, Vec<u8>>,
                          out: &mut String) -> Result<()> {
    for m in modules {
        emit_one_blob(&module_bytes_ident(&m.component_path, m.index_in_component),
                      &m.bytes, out)?;
        if async_fallback.ships_both_module_variants() {
            let key = (&m.component_path, m.index_in_component);
            emit_one_blob(&asyncify_ident(&m.component_path, m.index_in_component),
                          &asyncified[&key], out)?;
        }
    }
}
```

Compile-loop selects per backend (single site):

```js
_mods.set(<key>, await WebAssembly.compile(
    _preferredBackend === "asyncify" ? _module_bytes_N_asyncify : _module_bytes_N));
```

> **§4.1 correctness-critique fix (INTEGRATION-BLOCKER).** The v1 design
> passed `null` to `_selectSuspensionBackend` at pre-compile time and
> hoped it would return `"jspi"` (safe when JSPI is available) or
> `"none"` (which then "fell through" to asyncify at instantiate). That
> was broken: `_selectSuspensionBackend(null)` would call
> `_SUSPENSION_BACKENDS.asyncify.isAvailable(null)` — which tries to
> dereference `null.exports.asyncify_get_state` and throws. Also the
> semantic mixup between "which BLOB to compile" and "which backend to
> BIND after instantiate" is a Dual-mode-only concern; conflating them
> in the same function is what caused the chicken-and-egg.
>
> **New shape:** split the selector into two functions. `_selectBlob()`
> is Dual-mode's pre-compile blob picker; it looks only at *host
> capabilities that do not need an instance* — JSPI globals present →
> `"jspi"`; otherwise → `"asyncify"`. It never returns `"none"` because
> at least one of the two blobs is always compilable
> (JSPI-blob-under-JSPI or asyncify-blob-anywhere-else — an asyncified
> module still runs on JSPI hosts, just with the state machine
> dormant). Then per-instance `_selectSuspensionBackend(instance)`
> picks the driver AFTER instantiate as in the single-blob case.

```js
// Pre-compile blob picker — Dual mode only.
function _selectBlob() {
    if (typeof WebAssembly !== "undefined"
        && typeof WebAssembly.Suspending === "function"
        && typeof WebAssembly.promising === "function") {
        return "jspi";
    }
    return "asyncify";
}
const _preferredBackend = _selectBlob();
```

The per-instance selector remains unchanged (§Selector above); its
`_SUSPENSION_BACKENDS.asyncify.isAvailable(instance)` runs after
instantiate and safely inspects `instance.exports.asyncify_get_state`.

**Consumer / Implementer.** `Dual` in these roles collapses to `Asyncify`
semantics (we do not own the bytes, so we cannot ship two variants). Emit
a warning at CLI parse time when `Dual` is combined with `--role consumer`
or `--role implementer`: "`--async-fallback=dual` is only meaningful with
the transpile verb; treating as `asyncify` for role=<role>." Do not
error — the flag combination is not wrong, just no-op.

## Test plan

**New file: `tests/asyncify.rs`.** Follow the pattern established by
`tests/jspi.rs:103-166` (real-Node round-trip with a `probe_node_has_jspi`
gate; here we invert the probe).

- `asyncify_transform_adds_expected_exports` (shape).
  Emit with `AsyncFallback::Asyncify` + `AsyncImports::from_specs(["async-double"])`
  against `tests/fixtures/wat/99-jspi-async-import.wasm`. Parse the
  resulting `.mjs`, extract the `_module_bytes_0` blob, `wasmparser` its
  export section, assert the five `asyncify_*` exports are present.

- `asyncify_onlylist_matches_wit_matcher` (shape).
  Assert the transform is called with an `asyncify-imports` allow-list
  whose entries correspond one-to-one to the `AsyncImports` matcher's
  hits against this fixture's imports. Hook via a test-only interceptor
  around `transform_bytes`.

- `driver_is_inlined_when_fallback_enabled` (shape).
  Assert the emitted `.mjs` contains `_SUSPENSION_BACKENDS.asyncify = `
  when `AsyncFallback::Asyncify` and does *not* contain it under
  `AsyncFallback::None`.

- `module_runs_on_host_without_jspi` (round-trip, gated).
  Fixture: `tests/fixtures/wat/99-jspi-async-import.wasm`.
  Emit with `AsyncFallback::Asyncify`.
  Write a driver `.mjs` (`tests/asyncify/run.mjs`) that:
    1. `delete globalThis.WebAssembly.Suspending; delete globalThis.WebAssembly.promising;`
       (matches Report 3 §6; simulates a non-JSPI host on real Node —
       same subversion the JSPI probe uses in reverse).
    2. Dynamically imports the emitted `.mjs` — MUST NOT throw.
    3. Instantiates against an
       `async (x) => { await new Promise(r=>setTimeout(r,0)); return x*2; }`
       impl for `async-double`.
    4. Calls the export through `_driver.invoke`, asserts `42` for input `21`.

- `module_runs_on_real_jspi_when_asyncify_also_available` (round-trip, gated).
  Same fixture, `AsyncFallback::Dual`, `probe_node_has_jspi` passes,
  assert the `.mjs` picks `"jspi"` (via a debug export exposing
  `_backend`), assert the JSPI-native blob was the one compiled (assert
  the resulting `WebAssembly.Module` has no `asyncify_get_state` export).

- `single_inflight_guard_throws_on_reentrant_call` (round-trip, gated).
  Emit as above; instantiate; call the export once; while the promise is
  pending, call again; expect a synchronous throw containing
  `"single-inflight"`.

- `import_rejection_propagates_to_caller` (round-trip, gated).
  Impl returns `Promise.reject(new Error("nope"))`. Call the export;
  expect the returned Promise to reject with `"nope"`; expect a
  subsequent successful call to work (proves the aborted-unwind cleanup path).

**Simulating a non-JSPI host.** The `tests/jspi.rs::probe_node_has_jspi`
helper (L168-177) is a positive probe; the Asyncify tests need the
opposite — a driver script that runs on a JSPI-capable Node but deletes
`WebAssembly.Suspending` before importing the module. That works because
the emitted module reads `WebAssembly.Suspending` at load time inside
`JS_SUSPENSION_REGISTRY`'s populate-JSPI block, not before. Deleting after
import is too late; deleting before is the trick.

### Additional tests (folded in from the coverage-critique review)

- **Sync-return fast path** (§2a). Impl returns a plain value; assert
  `_driver.suspend` returns that value without touching `start_unwind`.
  Regression test that the "if not a thenable" bailout stays wired.

- **Already-resolved promise** (§2b). Impl returns `Promise.resolve(42)`.
  The driver still unwinds and rewinds even though the value is
  synchronously available; a "fast-path skips unwind" future refactor
  would corrupt state — this test locks the correct behaviour.

- **Multi-suspend per single export call** (§2c). Fixture: extend
  `99-jspi-async-import` (or add a new fixture) so `call(x)` invokes
  `async-double` twice sequentially. Exercises the `while
  (getState() === State.Unwinding)` loop past one iteration.

- **Post-rejection reuse** (§2e). Companion to
  `import_rejection_propagates_to_caller`: after rejection, verify
  descriptor-pointer reset — call the export N (10+) more times with
  successful impls; a broken `abortAndReset` fires
  `RuntimeError: unreachable` after 2-3 calls (the reproducer for §1.2).

- **Cross-driver reentrancy across composed instances** (§2f, driver
  map). Fixture: a composed component where two core instances both
  hold asyncify exports and both have suspending imports. Fire A while
  B is suspended; expect success (independent scratch regions);
  verify neither `inFlight` cell false-positives.

- **Descriptor overflow surfaces cleanly** (§2g). Set `STACK_SIZE = 64`;
  invoke a suspending call whose spill exceeds 64 bytes; expect the
  `RuntimeError: unreachable` trap with a clear-enough stack trace
  to blame the small stack.

- **Under-instrumentation traps loudly** (§3a — HIGHEST-VALUE
  addition). Impl returns a Promise for an import the caller *forgot*
  to list in `--async-imports`. Expected: caller sees a rejected
  Promise or a synchronous throw pointing at
  "missing --async-imports entry"; NOT silent corruption. This is the
  test that catches the whole class of allow-list mapping bugs the
  reverse-lookup work in §2.1 above might get wrong.

- **Allow-list wire-name matching** (§3b). Three fixtures side-by-side:
  jco `$root`-shape, hand-authored `env`-shape, and one composed
  component. All three should derive the correct allow-list from the
  same `AsyncImports::from_specs(["some-import"])` matcher.

- **Resource-method allow-list** (§3c). Uses
  `tests/fixtures/wasm/inflect.adopt.wasm` (already tests JSPI
  wildcard-iface); assert `[method]session.run` propagates through
  the allow-list.

- **Wildcard interface expansion** (§3e). `--async-imports
  'wasmos:host/http@0.1.0'` — assert the derived onlylist contains
  every `wasmos:host/http@0.1.0#*` import the module actually declares.

- **Implementer role Asyncify** (§4a). New shape test:
  `AsyncFallback::Asyncify + Role::Implementer` emits a
  `_driver.suspend(...)` wrap in the createImportBag output and
  documents the driver-injection contract the caller uses (they own
  the instance and must call `_SUSPENSION_BACKENDS.asyncify.bindInstance`
  themselves; the impl gets it via a new `memoryProvider.driver` field).

- **RuntimeGuest bailout is a bail!, not `unreachable!`** (§4b). Assert
  `EmitOptions { async_fallback: Asyncify, .. }` combined with
  `Role::RuntimeGuest` returns an `anyhow::Error` from
  `generate_with_options` — a clean caller-visible failure — not a
  panic.

- **Deferred-start under Asyncify** (§4c). Companion to
  `shape_reactor_init_promising_wrap_under_jspi`: assert the
  `_startFn` wrap becomes `_driver.invoke(_startFn)` under Asyncify.

- **Dual-mode non-JSPI round-trip** (§5a). Same fixture, `Dual`, delete
  JSPI globals, assert the driver actually runs the Asyncify state
  machine and the round-trip completes.

- **Dual-mode both-blobs snapshot** (§5b). Assert the emitted `.mjs`
  contains two distinct `_module_bytes_0` / `_module_bytes_0_asyncify`
  base64 blobs of different lengths — locks the layout choice
  (Layout B) at the byte level.

- **Dual pre-compile probe returns "jspi" or "asyncify" only** (§5c).
  Unit test on `_selectBlob()` — never returns `"none"`; asserts the
  fix to §4.1 stayed in place.

- **Dual on non-transpile role warns and degrades** (§5d). Run
  `wit-js-bindgen --role consumer --async-fallback=dual` and assert
  the stderr warning fires and the emit shape is `Asyncify`-equivalent
  (single-blob).

- **`--async-fallback=asyncify` without the feature fails clearly**
  (§6a). Compile the test binary WITHOUT `--features asyncify`; assert
  the emit-time error contains the exact `cargo install --features
  asyncify` hint. `--cfg wit_js_bindgen_test_no_asyncify` or a
  separate `cargo test --no-default-features` job.

- **`WIT_JS_BINDGEN_WASM_OPT=/bad/path` errors clearly** (§6b). Point
  at a nonexistent path; assert the error contains the path and
  "failed to spawn".

- **`WIT_JS_BINDGEN_WASM_OPT` shell-out round-trip** (§6c). Gated on
  `wasm-opt` on PATH; assert an emit via the shell-out path produces
  a working module byte-for-byte equivalent to the crate path.

- **`cabi_realloc` missing** (§6d). Fixture with the export renamed;
  assert `bindInstance` throws the "missing realloc export" error.

- **Double-Asyncify** (§6e). Feed an already-asyncified module through
  the transform; expected: no-op or clean error, not silent
  double-instrumentation.

- **Precedence source-order lock** (§7a). Grep the emitted
  `_selectSuspensionBackend` body for the literal ordered branches
  `if (_SUSPENSION_BACKENDS.jspi ...)` before
  `if (_SUSPENSION_BACKENDS.asyncify ...)`. Textual test guarding
  against a "smart" refactor that flips iteration order.

- **No-backend guard fires with expected message** (§7b). Delete
  JSPI globals, compile a module with no `asyncify_*` exports (i.e.
  `--async-fallback=none` output pretending to be asyncify), expect
  the suspension guard to fire at load with the "neither available"
  wording.

- **Snapshot: Asyncify-transformed emit** (§8a). Add
  `tests/expected/9X-jspi-asyncify/` — `--async-imports=async-double
  --async-fallback=asyncify` on `99-jspi-async-import.wasm`. Registers
  in `tests/snapshots.rs`. Catches whitespace-and-formatting drift in
  `JS_ASYNCIFY_DRIVER` between PRs.

- **Snapshot: Dual-mode emit** (§8b). Add `tests/expected/9X-jspi-dual/`
  — same fixture, `--async-fallback=dual`. Locks the two-blob layout
  and the compile-loop shape.

- **Snapshot: guard text under `AsyncFallback::None`** (§8c). Lock
  the current wording so an accidental branch that changes it only
  under `None` is caught immediately.

### Cross-browser matrix — deferred to follow-up

The whole point of Phase B is real-browser support, but the primary
tests all run on Node with `delete WebAssembly.Suspending` as a
simulation. That's an acceptable CI signal (the simulation exercises
the same code paths a real Firefox does at the JS layer) but it does
not catch engine-specific differences in `WebAssembly.Function`
availability, microtask ordering, or Workers-shape restrictions.

Follow-up task: new `tests/asyncify-browser.rs`, gated on
`WIT_JS_BINDGEN_BROWSER=firefox|safari|chromium|workerd`, using
Playwright or `wasm-bindgen-test` in headless mode. One gated test in
CI on Firefox Nightly is worth twenty simulated ones (§9a critique).
Scoped as PR 5 in §Sequencing; does not block PR 2.

> **2026-08-20 amendment.** Design + skeleton landed as
> `docs/design-async-phase-b-pr6-browser-ci.md`; see §Sequencing PR 6
> above. The workflow file itself is still deferred — the design doc
> is the source of truth for the harness shape, env-gate matrix, and
> the workerd fixture strategy.

## Migration & compat

> **2026-08-20 amendment.** The caller-facing upgrade path for Phase A
> `--async-imports` consumers now lives in `docs/async-migration.md`
> (Phase A JSPI-only → Phase B `SuspensionBackends`-aware emit).
> The bullets below stay as the internal-code migration list — new-
> `EmitOptions`-field additions, `emit_jspi_guard` → `emit_suspension_guard`
> rename, snapshot regen — and are strict-subset of what
> `docs/async-migration.md` calls out for external callers.

**Existing tests that need updating.**

- `tests/jspi.rs:37-40`, `77-80`: `EmitOptions` struct literals gain the
  three new fields via `..Default::default()`.
- `tests/jspi.rs:45` (`--async-imports requires WebAssembly.Suspending`)
  and any parallel assertion in `tests/transpile.rs`: the guard text
  changes when `emit_jspi_guard` is renamed to `emit_suspension_guard`.
  New expected text under `AsyncFallback::None` is
  `"--async-imports requires JSPI (host lacks WebAssembly.Suspending)"`;
  under `AsyncFallback::Asyncify` it is
  `"--async-imports needs JSPI or Asyncify driver; neither available"`.
- `src/main.rs:178-181`, `224-227`: struct literals get the new fields.

**Existing snapshots (`tests/expected/**/*.mjs`).** Zero snapshot fixtures
default to `AsyncFallback != None`, so no snapshot content changes under
the new default. The `_SUSPENSION_BACKENDS` registry constant is emitted
only when `async_fallback != None`, so `None`-mode snapshots stay
byte-identical. Verify with `cargo test` post-refactor; if any snapshot
drifts, it means the guard-rename leaked into a `None`-mode output and
needs its `if !async_imports.is_empty()` guard tightened.

**Backward compatibility.** `AsyncFallback` defaults to `None`, so
existing callers get the current behaviour. `EmitOptions` implements
`Default`, so any downstream caller using struct-update syntax
(`EmitOptions { async_imports, ..Default::default() }`) picks up the new
fields without a source break. Callers using positional-field literals
must add the new fields — flagged by a compile error, which is the
correct signal.

## Risks / open questions

- **Component-model exception handling.** Asyncify partially supports
  `-fwasm-exceptions`: "everything except handling unwinding from within a
  catch block" (`Asyncify.cpp` ~L90). Our guest components today do not use
  wasm-exceptions; if that changes, we need an audit of any component
  compiled with `-fwasm-exceptions` and the `asyncify-asserts` opt-in.

- **`memory.grow` during suspend.** The driver re-creates the `DataView`
  per call, so the descriptor is not held stale. But any *other*
  DataView / typed-array cached anywhere in the emitted marshaling code
  (`_dv(mem)`, `src/marshal.rs:10`) is detached after a grow. We audit
  `_dv` call sites for cross-suspend caching and add a comment;
  no other change is expected because `_dv` is called fresh per marshal.

- **Wildcard exact-match in AsyncImports vs. Binaryen wildcards.** We
  intentionally do not use Binaryen's `mod.field*` wildcard because we
  can enumerate. If a component ever appears whose core imports include
  compiler-generated variants (`fetch$stub`, etc.) that the WIT-side
  matcher does not cover, the transform will under-instrument and a
  suspend will trap. Mitigation: add a `--asyncify-verbose` mode that
  reports every import-section entry not matched by the onlylist.

- **cabi_realloc invocation cost.** Our 16 KB allocation runs once per
  instance-bind. If a caller repeatedly instantiates (e.g. per-request
  in a serverless worker), that is 16 KB of guest memory pinned per
  instance. Document.

- **Timeout / abort model.** The driver has no way to cancel a stuck
  pending promise (Asyncify has no `abort_unwind` primitive). If a host
  bug never resolves the pending value, every subsequent export throws
  `bad state 1`. Recommendation: document that callers should apply their
  own timeout at the JS boundary and drop the instance on timeout;
  do not attempt cleanup inside the driver.

- **`cabi_realloc` not exported.** Rare, but a hand-authored core module
  might omit it. Detect at `bindInstance` time and throw a clear
  "Asyncify requires the module to export cabi_realloc; recompile with
  wit-component or supply an allocator." Do not attempt to squat on
  low-memory addresses as `asyncify-wasm` does.

- **Reentrancy across instances.** Two independent instances have
  independent drivers and independent descriptors — safe. Two callers
  concurrently invoking exports on the *same* instance are unsafe
  (single-inflight); document.

## Sequencing

Five PRs plus one deferred cross-browser PR, in order:

1. **`feat(async): _SUSPENSION_BACKENDS registry + AsyncFallback enum`.**
   Introduces `AsyncFallback` in `src/emit/mod.rs`, `JS_SUSPENSION_REGISTRY`
   in `src/marshal.rs`, `--async-fallback` on both CLI verbs, and the
   `_driver.suspend / _driver.invoke` rewrite of every current
   `Suspending` / `promising` wrap site. Ships **JSPI backend only** with
   the corrected `invoke` (no `WebAssembly.Function` gate — see §JSPI
   backend); Asyncify backend entry stays `null`. Renames
   `emit_jspi_guard` to `emit_suspension_guard`. `AsyncFallback::Asyncify` /
   `Dual` on the CLI still error out with a build-hint message.
   Byte-identical output for `AsyncFallback::None` — no snapshot churn.
   Migrates the JSPI tests in `tests/jspi.rs` to the new guard text.
   Effectively "Phase A landed for real."

2. **`feat(async): wiring — reverse core-import → WIT lookup`** (§2.1).
   Adds `Wiring::core_import_provenance` computed during
   `extract_wiring`, and `wiring.resolve_core_import_to_wit`. Includes
   the multi-hop alias / `FromExports` traversal work called out in the
   correctness critique. Test-only in this PR — no CLI or emit surface
   change; the helper lands with a fixture-driven test suite that
   covers jco `$root`-shape, hand-authored `env`-shape, and one
   composed component. Splits out from PR 3 because it's a real body of
   work in the wiring extractor that we do not want to review inside a
   larger transform-integration diff.

3. **`feat(async): asyncify backend + wasm-opt integration`.**
   Adds the `asyncify` Cargo feature, `wasm-opt` dependency,
   `src/emit/asyncify.rs` (transform + onlylist derivation using PR 2's
   reverse lookup), `JS_ASYNCIFY_DRIVER` in `src/marshal.rs`, the
   transpile-role byte-rewrite pass with the corrected pass order
   (opt → asyncify → opt), the per-core-instance driver map, the wasm64
   rejection gate, and the escape-hatch `WIT_JS_BINDGEN_WASM_OPT` env
   var. Turns on `AsyncFallback::Asyncify` end-to-end in the transpile
   lane. New tests in `tests/asyncify.rs` covering the correctness-
   critique fixes (sync-return, immediate-resolve, multi-suspend,
   post-rejection reuse, single-inflight, `cabi_realloc` missing,
   under-instrumentation traps).

4. **`feat(async): --async-fallback=dual layout`.** **[Landed.]**
   Adds the second base64 blob per module in `emit_module_byte_blobs`,
   the two-function selector split (`_selectBlob` pre-compile,
   `_selectSuspensionBackend` post-instantiate), and the CLI validation
   that `Dual` on non-transpile roles degrades to `Asyncify` with a
   warning. Round-trip tests for both directions (JSPI-picks-JSPI +
   non-JSPI-picks-Asyncify) plus the byte-level "both blobs present"
   snapshot. See §Status footnote for the PR 4 landing summary.

5. **`docs(async): design + migration notes`.** **[Landed.]**
   Landed as `docs/async-caller-guide.md` (the public caller surface —
   `SuspensionBackends`, driver contract, `--async-fallback` per role,
   two-step Implementer flow) plus `docs/async-migration.md` (upgrade
   path from Phase A JSPI-only emit — `EmitOptions` field additions,
   guard-text rename, snapshot-regen recipes). Also expands
   `docs/design.md`'s async section to reference the fallback flag and
   updates `README` with `--async-fallback` usage. PR 4 dropped the
   transpile-verb `Dual` arm of `warn_if_fallback_unimplemented`;
   this PR finished the cleanup for the `generate` verb's remaining
   Asyncify-without-feature branch.

**Deferred** (does not block PR 3):

6. **`test(async): cross-browser matrix`** (§9 test-coverage critique).
   `tests/asyncify-browser.rs`, gated on env vars
   `WIT_JS_BINDGEN_BROWSER=firefox|safari|chromium|workerd`. One gated
   test in CI on Firefox Nightly is worth twenty simulated ones.
   Landing this after PR 3 lets us validate the whole point of the
   feature against real engines.
   > **2026-08-20 amendment.** Design + skeleton landed as
   > `docs/design-async-phase-b-pr6-browser-ci.md` (Playwright harness,
   > env-gate matrix, workerd fixture strategy). The actual browser
   > CI workflow is still deferred — the design doc is the source of
   > truth for the eventual wiring.

7. **`feat(async): export auto-wrap`** — task #16 follow-up.
   > **2026-08-20 addition.** Design landed as
   > `docs/design-async-phase-b-export-autowrap.md`: the emitter
   > detects component-level `async` export attributes and wraps
   > them with `_driver.invoke` at emit time so callers don't have to
   > reach into `SuspensionBackends` for the every-export case. Sits
   > on top of PR 3.5 (which shipped the manual-wrap contract).

Consumer- and Implementer-role Asyncify wire-up (which needs the
`memoryProvider.driver` contract extension and the loosened
`instantiate()` signature) landed as PR 3.5 (see the
`SuspensionBackends` frozen re-export and the "façade + implDriver"
split documented above). The RuntimeGuest role stays deferred to a
separate Phase C and gets an `anyhow::bail!` guard in PR 3 (not
`unreachable!` — see §4b test coverage critique).
