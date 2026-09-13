# ADR 0031 — Linker host-callback primitive for `host:wasmtime`

- **Status:** Proposed (Revision 3 — 2026-09-12: cancellation for
  in-flight callbacks; supersedes Revision 2 two-component model
  after reentrancy analysis)
- **Date:** 2026-09-12
- **Supersedes:** —
- **Superseded by:** —
- **Related docs (this repo):**
  `wit/linker.wit` (the interface this ADR extends),
  `wit/instance.wit` (source of `wasm-func` handles today),
  `wit/refs.wit` (`val` variant + `wasm-func` resource),
  `docs/adr/ADR-0004-portable-adapter-owns-capability-semantics.md`
  (portability pillar; this ADR does not violate it),
  `docs/adr/ADR-0022-cm-linker-sharing.md` (Linker sharing rules),
  `docs/adr/ADR-0029-runtime-abstraction-wasmtime-versioning.md`
  (adapter versioning; determines rollout window),
  `examples/guest-demo-jit-loader/` (the closest existing pattern)
- **Related docs (fijivm repo):**
  `~/git/fijivm/doctrine/forks/jit-via-host-wasmtime-2026-09-11/p0-log.md`
  (the recon that identified the missing primitive),
  `~/git/fijivm/crates/fiji-jit-guest/wit/jit-loader.wit` (the
  driving use case — Fiji's `fiji:jit-loader/host@0.1.0`)

## Context

`host:wasmtime@0.10.0`'s `linker.define-func` accepts only
`borrow<wasm-func>` — handles that must be obtained from
`instance.get-func` on an already-compiled wasm instance. The
Linker is **wasm-to-wasm only**: a component cannot register its
own logic as a host-side callback target for a wasm module's
core-wasm import.

For workloads that stay entirely at the component-model surface —
guests importing `wasi:*`, `wasmos:runtime/*`, etc. — this is
correct. WASI has no need for arbitrary component-supplied
callbacks; the capability layer settles that.

**Language runtimes with in-wasm substrates do have that need.**
The concrete case study is Fiji (JVM as a WebAssembly component,
running on wasmOS as of `fijivm v0.6.0-rc1`):

- Fiji's substrate (`libjvm-jit.wasm`, HotSpot Zero interpreter
  compiled to wasip1 PIC) imports `env.fiji_jit_instantiate_into_table`
  as a core-wasm host function.
- Its role: take (mem-offset, byte-len) into the substrate's own
  linear memory, compile those bytes as a wasm module, instantiate
  against a Linker sharing the substrate's memory + table, register
  the new instance's `jit_func` export into the substrate's
  `__indirect_function_table`, return the install index.
- Semantics require **round-trip**: wasm module calls host, host
  synthesizes new wasm module + installs into shared table, wasm
  module resumes with the install index.

In the current `fijivm/crates/fiji-shell/` embedder, this is
satisfied by `wasmtime::Linker::func_wrap`. Every Rust-native
wasmtime embedder handles it the same way; every language runtime
compiled to wasm has some variant of this need (Python eval,
Ruby JIT hooks, LLVM MCJIT-style loaders, custom syscalls).

`host:wasmtime` cannot satisfy this today. `wasm-func` handles
only come from `instance.get-func`, and a core-wasm function
body cannot reach the component-model boundary to invoke a
component's own logic.

The gap is **not a capability question** — the component can
already `module-compile.from-binary` on arbitrary bytes and
instantiate anything it wants. What's missing is a **shape** for
"wire a linker import to callback dispatch back into the
registering component."

Fiji is the concrete driver, but the primitive is
language-runtime-general. Endive/JVM (which consumes
`adapter-wasm-cm` rather than a native adapter per ADR-0004) hits
the same wall for the same reason.

## Revision 2 — reentrancy resolution: two-component model

Prototype implementation surfaced a design flaw in Revision 1's
"caller's own component receives the callback" shape.

### The flaw

The concrete execution flow for Fiji's use case (and every use case
this ADR serves):

1. Component X calls `linker.instantiate(inner_module)` on a linker
   with a `define-func-with-callback` registration
2. Inside `instantiate`, the nested wasm module invokes the
   registered import
3. The wasmtime linker closure fires; needs to dispatch to a
   component's `handle-linker-callback` export
4. **X is currently on the stack** — suspended inside step 1

Wasmtime traps reentrant calls into the same component instance.
If the recipient IS X, dispatch fails with a reentrancy trap.
Revision 1 didn't spot this because the WIT shape looked correct
in isolation.

### Resolution

**The callback recipient is a DIFFERENT component from the
registrar.** Split responsibilities:

- **Component X (registrar)**: instantiates the substrate,
  registers the callback, drives the workload. Calls
  `linker.instantiate` and is suspended inside it when the
  callback fires.
- **Component Y (recipient)**: exports `handle-linker-callback`.
  Not on any wasmtime stack when the callback fires. Free to
  invoke `host:wasmtime` operations arbitrarily — including
  `module-compile`, `linker.instantiate` on its OWN linker, etc.

X and Y are wired at deployment time. See §Recipient identity below.

### Recipient identity

The registrar names the recipient by a **recipient-cap** — an
opaque `u64` handle wasmos assigns when the embedder designates a
component as a callback recipient. Two ways this gets designated:

1. **Manifest-declared**: the wasmos deployment manifest names
   which component acts as the recipient. Wasmos assigns
   recipient-cap at load-time; guests receive it via a
   `wasmos:runtime` capability call
   (`get-callback-recipient() -> option<u64>`).
2. **Registrar declares by identity**: the registrar imports
   `host:wasmtime/callback-recipient-registry` (new interface,
   see WIT below) and calls
   `resolve(component-uri: string) -> option<u64>` to look up
   a recipient by well-known name. Fits ad-hoc deployments
   where the recipient is discovered at runtime.

Either path produces a `u64` handle the registrar passes into
`define-func-with-callback`.

### What this changes concretely

- **WIT**: `define-func-with-callback` gains a
  `recipient-cap: u64` parameter. If invalid, registration
  fails with `error::callback-recipient-not-found`.
- **Recipient identification**: new interface
  `callback-recipient-registry` with `resolve` and
  `list-recipients`.
- **Deployment**: manifests can declare `callback-recipient`
  entries naming component-role tuples that get resolved to
  `u64` handles at load.
- **Fiji integration**: fiji-jvm-cli-jit.component.wasm becomes
  a composition of TWO components:
  - `fiji-jit-registrar` — instantiates the substrate,
    registers callback, is on-stack during `linker.instantiate`
  - `fiji-jit-recipient` — exports `handle-linker-callback`,
    does the compile+install work via `host:wasmtime`
  Both together satisfy the fiji:jit-loader/host@0.1.0 contract
  the substrate expects.

### What this doesn't change

- Security posture (still opt-in on both sides)
- Execution semantics (still sync, still deadline-bounded, still
  trap-propagating)
- ABI (still numeric val-types only)

## Revision 3 — cancellation for in-flight callbacks (2026-09-12)

A downstream consumer landed a requirement not present in the
Revision 2 design: an in-flight callback dispatch must be
cancellable while the recipient's `handle-linker-callback` is
still executing.

### Driving cases

1. **Registrar-initiated abort.** The registrar's own outer
   workload discovers, mid-callback, that the result is no longer
   needed (user aborted, upstream produced a better answer, etc.)
   and wants to stop the recipient promptly rather than pay the
   full callback cost.
2. **Deadline enforcement during long callbacks.** Today the
   caller's execution-deadline only surfaces after the callback
   returns (Semantics §Deadline budget). A callback that ignores
   time can consume budget it should not — the DoS surface named
   in §Security is real, not just theoretical.
3. **Embedder-initiated store shutdown.** When wasmos tears down
   a store (deployment stop, host shutdown, cascading failure),
   any in-flight callback must unwind promptly so the store can
   drop; otherwise shutdown blocks on the slowest recipient.

### Shape

Cooperative cancel-token, added as an extra `borrow` argument to
`handle-linker-callback`. Three tripping signals populate the
token: registrar call, deadline expiry, store shutdown. The
recipient polls `is-cancelled` at safe points and returns
`err("cancelled")` on observing a trip; per the existing sync
semantics, that traps the calling wasm module with a
linker-callback-error carrying the message.

Non-cooperative recipients (recipients that never poll) still
run to completion or to deadline trap. Cancellation narrows the
DoS surface, it does not close it — matching wasmtime's own
"execution is cooperatively interruptible via epochs" posture.

### Why cooperative, not preemptive

Preemptive termination of the callback body would require
tearing down the recipient's component instance mid-call. That
violates the component-model no-partial-state guarantee and
loses any state the recipient held for other callers. Cooperative
cancellation is the only shape that preserves ADR-0004's
capability-semantics invariants across the boundary.

### What this changes concretely

- **WIT**: `handle-linker-callback` grows a
  `cancel: borrow<cancel-token>` argument. New `cancel-token`
  resource with `is-cancelled: func() -> bool`. New
  `cancel-inflight-callback` on the linker interface.
- **Recipient contract**: recipients that do bounded work
  (< 1ms) may ignore the token; recipients that do unbounded or
  IO-shaped work MUST poll at safe points. Conformance suite
  gets a slow-recipient case that must observe cancellation.
- **Fiji integration**: `fiji-jit-recipient`'s
  `handle-linker-callback` (compile + install) polls between
  compile phases; on trip, drops the partial module and returns
  `err("cancelled")`. The substrate sees a trap on the JIT
  install site; standard JIT-failure recovery applies.

### What this doesn't change

- Registrar/recipient split from Revision 2
- Sync execution model (still no other-task-runs-meanwhile from
  the wasm caller's perspective)
- ABI (still numeric val-types for args and results; the
  cancel-token is a component-model resource, not part of the
  numeric ABI)
- Capability model — cancellation is a signal on an in-flight
  call, not a new grant

## Revision 4 — Path D-atomic: caller-shaped JIT install (2026-09-13)

### Driving problem

Revision 3 landed the callback dispatch chain but left the JIT
install ownership problem open. The registrar creates a nested
`Store<GuestStoreState>` for the substrate; wasm-memory, wasm-table,
engine, and store all live inside it. The recipient runs in the
outer `Store<HostState>` where wasmos's host code executes. For
the recipient's JIT install to work — compile the emitted module in
the substrate's engine, instantiate it in the substrate's store
sharing the substrate's memory + table, grow the substrate's table
by one entry — the recipient must reach those handles at dispatch
time. Revision 3 gave the recipient only numeric callback args and
a cancel token; it had no access to the substrate's store.

### Paths considered (all in Rev 4)

- **A**. Extend `handle-linker-callback-ext` with
  `borrow<store>` + `borrow<engine>` + `borrow<wasm-memory>` +
  `borrow<wasm-table>`. Widest surface; recipient gets full
  substrate-store capability (arbitrary `linker.instantiate`,
  arbitrary `memory.write`).
- **B**. Add `store()` + `engine()` accessor methods on
  `wasm-memory` / `wasm-table` so the recipient can derive
  everything from a borrow. Same capability breadth as A but
  more invasive to the base `instance.wit` surface.
- **C**. Defer Rev 4; keep the initialize-owned handshake as
  the JIT install path. Fragile (single-shot store ownership
  transfer; no clean way for the registrar to also
  `linker.instantiate(substrate)` after handing the store away).
- **D-general**. Mirror `wasmtime::Caller<'_, T>` faithfully —
  `caller.engine()`, `caller.store()`, `caller.get-memory(name)`,
  `caller.get-table(name)`. Same capability breadth as A.
- **D-atomic** (chosen). Same shape as `Caller` (dispatch-scoped
  context handle) but the only method is `install-jit-func`. All
  compile + instantiate + table.grow work happens inside wasmos
  where the store-generic mess is invisible; recipient's only
  capability against the substrate's store is "install one new
  JIT function." Enforces the Fiji containment invariant at
  wasmos level (rejects imports other than `env.memory` +
  `env.__indirect_function_table`).

### Decision — Path D-atomic

New WIT (`host:wasmtime/caller.wit`):

```wit
interface caller {
    use types.{error};

    resource caller {
        /// Read bytes-length bytes from calling instance's memory,
        /// compile, instantiate sharing memory+table, grow table by 1
        /// with a funcref to func-name. Returns install index.
        install-jit-func: func(
            bytes-offset: u64,
            bytes-length: u64,
            func-name: string,
        ) -> result<u64, error>;
    }
}
```

Add to `host:wasmtime/callback-recipient.wit`:

```wit
use caller.{caller};

handle-linker-callback-ext: func(
    id: u64,
    args: list<callback-val>,
    cancel: borrow<cancel-token>,
    caller: borrow<caller>,
) -> result<list<callback-val>, string>;
```

Add to `host:wasmtime/linker-callback.wit`:

```wit
define-func-with-callback-ext: func(
    linker: borrow<linker>,
    store: borrow<store>,
    module: string,
    name: string,
    param-types: list<val-type>,
    result-types: list<val-type>,
    recipient-cap: u64,
    callback-id: u64,
) -> result<_, error>;
```

The registrar picks per callback: `define-func-with-callback`
routes to `handle-linker-callback` (plain, Rev 3), while
`define-func-with-callback-ext` routes to
`handle-linker-callback-ext` (with a fresh caller resource
per dispatch, Rev 4).

The `caller` interface is imported by `runtime-host` (wasmos
implements the `HostCaller` trait); `callback-recipient` stays
recipient-exported (wasmos calls into it via raw wasmtime
`Func::call_async`).

### Security posture

The caller resource narrows the capability the recipient gains
per dispatch. Compared to Path A / D-general:

- **What the recipient can do**: install one new function into
  the calling instance's indirect table. That's it.
- **What the recipient cannot do**: read or write the substrate's
  memory outside the byte-range for the emitted module bytes;
  instantiate modules against the substrate's store with imports
  other than `env.memory` + `env.__indirect_function_table`;
  reach the substrate's engine or store as first-class handles.
- **Containment invariant enforcement**: wasmos checks the
  emitted module's imports at instantiate time. Violation
  returns an error result; the callback traps at the substrate's
  call site with a diagnostic message.
- **Emergent capability**: whatever the newly installed JIT
  function itself does when the substrate later calls it. That's
  bounded by the same `env.memory` + `env.__indirect_function_table`
  imports — no new capability, just new code operating within the
  substrate's existing memory/table.
- **Reference for reviewer**: the recipient can NOT be used to
  smuggle capabilities across the substrate/recipient boundary.
  All the recipient can do with the caller is `install-jit-func`
  with bytes from the substrate's own memory. The recipient
  cannot inject bytes of its own.

### Substrate re-export requirement

Path D-atomic requires the substrate to re-export its
`env.memory` and `env.__indirect_function_table` imports under
those same names ("memory" and "__indirect_function_table"). This
is a substrate-side build change (a trivial `(export ...)` pair);
Fiji's `libjvm-jit.wasm` substrate build recipe is updated
alongside. Substrates that don't re-export fail with
`error::no-substrate-memory` / `error::no-substrate-table` at
first dispatch — diagnostic-friendly.

### What this doesn't change

- Rev 2 registrar/recipient split — recipient is still a
  separate component from the registrar
- Rev 3 cancellation — cancel-token still passed to
  handle-linker-callback-ext exactly as to handle-linker-callback
- ABI for numeric args + results (still numeric val-types)
- The plain `define-func-with-callback` path still exists for
  callbacks that don't need caller access (e.g. tier-up
  decisions, deopt callbacks, callbacks that only need to
  read/write scalar arg values)

## Decision

Add to `wit/linker.wit`:

```wit
/// Wasm value type payload for callback args/results. Same shape
/// as `refs.val` minus reference-type cases — callbacks operate
/// at core-wasm ABI, so numeric types only. Reference passing
/// requires the full component-model boundary.
variant callback-val {
    v-i32(s32),
    v-i64(s64),
    v-f32(f32),
    v-f64(f64),
}

/// Register `(module, name)` as a host-callback import. When any
/// subsequently-instantiated wasm module imports a function under
/// this key with a matching signature, invocations dispatch back
/// to the registering component's exported `handle-linker-callback`
/// with the supplied `callback-id`.
///
/// The signature is checked at instantiation time: an importing
/// module with mismatched param or result types fails
/// `linker.instantiate` with a linker error.
///
/// `recipient-cap` identifies the RECIPIENT component that receives
/// dispatches. MUST be a valid cap obtained from
/// `callback-recipient-registry.resolve` or a wasmos-runtime
/// capability call. The recipient is a different component from the
/// registrar (see §Revision 2 reentrancy resolution).
///
/// `callback-id` is guest-supplied and opaque to the host. The
/// recipient component uses it to route dispatches to the right
/// internal handler.
///
/// Dispatch is **synchronous**: the wasm thread blocks until the
/// recipient's callback returns. Callback execution consumes the
/// registrar's execution-deadline budget, not a separate quota.
///
/// A callback that returns `err(<error>)` traps the calling wasm
/// function; the guest sees a standard wasm trap.
define-func-with-callback: func(
    store: borrow<store>,
    module: string,
    name: string,
    param-types: list<val-type>,
    result-types: list<val-type>,
    recipient-cap: u64,
    callback-id: u64,
) -> result<_, error>;

/// Look up a callback-recipient component by well-known URI.
/// Returns the `recipient-cap` to pass to
/// `define-func-with-callback`. Deployments configure the
/// URI→component mapping via manifest.
resolve-callback-recipient: func(
    component-uri: string,
) -> option<u64>;

/// Cancellation signal for an in-flight callback dispatch.
/// Handed to the recipient as `borrow<cancel-token>` on each
/// `handle-linker-callback` invocation. Cooperative: the recipient
/// polls at safe points and returns `err("cancelled")` on trip.
///
/// A single token instance is scoped to one dispatch — it is not
/// reused across callbacks and does not outlive the dispatch.
resource cancel-token {
    /// Returns true once the callback has been cancelled by any
    /// of: registrar call to `cancel-inflight-callback`, caller's
    /// deadline expiry, or embedder-initiated store shutdown.
    /// Idempotent; monotonic (never flips back to false).
    is-cancelled: func() -> bool;
}

/// Signal cancellation to any in-flight callback whose
/// `callback-id` matches on this store. Idempotent — cancelling
/// an already-completed callback is a no-op, not an error.
///
/// Intended caller is the registrar (or a component the registrar
/// delegated the id to). Callers other than the registrar are
/// rejected with `error::callback-not-owned`.
///
/// Does NOT wait for the callback to unwind. Returns as soon as
/// the token is tripped. The wasm caller's next resume observes
/// either the recipient's `err("cancelled")` trap or a completion
/// value if the callback finished before it polled the token.
cancel-inflight-callback: func(
    store: borrow<store>,
    callback-id: u64,
) -> result<_, error>;
```

Add to a companion world file (`wit/callback-recipient.wit`):

```wit
package host:wasmtime@0.11.0;

/// Components that call `linker.define-func-with-callback` must
/// export this interface. Registration verifies the export exists;
/// components without it get `error::callback-recipient-missing`.
interface callback-recipient {
    use linker.{callback-val, cancel-token};

    /// Handle a linker-callback dispatch. `id` is whatever the
    /// component passed as `callback-id` at `define-func-with-callback`
    /// time. `args` matches the declared `param-types` in count and
    /// type; the returned list must match `result-types` or the host
    /// traps the caller.
    ///
    /// `cancel` is scoped to this dispatch. Recipients doing
    /// bounded work (< ~1ms) may ignore it. Recipients doing
    /// unbounded, IO-shaped, or nested-instantiation work MUST
    /// poll `cancel.is-cancelled()` at safe points and return
    /// `err("cancelled")` on trip. See §Semantics.Cancellation.
    handle-linker-callback: func(
        id: u64,
        args: list<callback-val>,
        cancel: borrow<cancel-token>,
    ) -> result<list<callback-val>, string>;
}
```

Ships in `host:wasmtime@0.11.0`. `host:wasmtime@0.10.0` remains
unchanged — no existing component is affected.

## Semantics

### Dispatch scope

Registration is **per (linker, component)**. A callback
registered by component X on linker L is dispatched only when a
wasm module instantiated **through L** invokes the matching
import. If X hands L to Y and Y instantiates a module,
dispatches still route to X's `handle-linker-callback` — the
registration captures the registering component's identity, not
the linker's.

If Y wants its own callbacks, Y registers its own on a linker Y
controls. There is no cross-component callback hijacking.

### Execution model

Synchronous, single-threaded from the wasm module's perspective.
When wasm calls the registered import:

1. Host suspends wasm execution
2. Host invokes `component.handle-linker-callback(id, args)`
3. Component returns `ok(results)` or `err(msg)`
4. Host either resumes wasm with results, or traps wasm with a
   linker-callback-error trap carrying msg

No async yielding, no other-task-runs-meanwhile. If the component
needs to do async work, it marshals it; the wasm thread waits.

### Deadline budget

Callback execution consumes the **caller's** execution-deadline
budget. There is no separate accounting. A callback that runs
long delays the wasm module's next progress; if the deadline
expires during the callback, the trap surfaces on wasm's next
resume — but see §Cancellation for the earlier signal path that
lets the recipient bail before the deadline hits.

### Cancellation

An in-flight callback can be cancelled cooperatively while the
recipient's `handle-linker-callback` is executing. Three signals
trip the `cancel-token` handed to the recipient:

1. **Registrar-initiated.** The registrar (or a component the
   registrar delegated the id to) calls
   `linker.cancel-inflight-callback(store, callback-id)`. The
   token trips immediately; the registrar's call returns without
   waiting for the recipient to observe.
2. **Deadline expiry.** When the caller's execution-deadline
   elapses while the callback is still running, wasmtime's
   epoch-interruption trips the cancel-token BEFORE surfacing the
   deadline trap. This gives the recipient a chance to unwind
   cleanly rather than being cut off at an arbitrary point.
3. **Store shutdown.** When the embedder initiates teardown of
   the store, every in-flight cancel-token on that store trips.
   Recipients unwind, and the store drop then completes.

Cancellation is **cooperative**. The recipient's callback body
polls `cancel.is-cancelled()` at safe points and returns
`err("cancelled")` on observing a trip; the sync trap-propagation
path (§Execution model step 4) surfaces that as a
linker-callback-error trap on wasm's resume. A recipient that
never polls the token runs to completion — at which point the
deadline / shutdown path surfaces its own trap regardless. See
§Security.Cancellation and DoS.

Cancellation is **not preemptive**. Force-terminating a callback
body mid-execution would tear the recipient component instance
across a boundary that the component-model no-partial-state rule
protects; the recipient would leak any locks, allocations, or
handles it held for other callers. The cooperative shape is the
only one that preserves ADR-0004's capability-semantics
invariants across the callback boundary.

**Safe-point cadence.** Recipients doing bounded work (< ~1ms)
may ignore the token. Recipients doing unbounded, IO-shaped, or
nested-instantiation work MUST poll at a cadence that keeps
worst-case cancel-to-observe latency inside the caller's
deadline budget. The conformance suite includes a slow-recipient
case (§Verification) that a non-polling recipient fails.

**Nested dispatch.** If the recipient's `handle-linker-callback`
itself invokes `linker.instantiate` and the inner wasm triggers
another registered callback, the inner callback receives its
OWN cancel-token — one dispatch, one token. Cancellation of the
outer dispatch trips the outer token; the outer recipient
observes it after its inner call returns (or the inner recipient
observes the deadline-driven trip and returns cancelled, which
bubbles up). Open question §6 tracks whether propagation
should also be automatic.

### Reentrancy

The component's callback MAY invoke `linker.instantiate` on the
same linker, MAY call `host:wasmtime` freely, MAY invoke exports
of other instances it already holds. What it MUST NOT do is
call into the specific wasm module currently suspended on the
callback (wasmtime enforces this — a reentrant call into the
same instance traps). This constraint matches wasmtime's own
Linker::func_wrap semantics.

### ABI

Callbacks receive raw core-wasm values (i32/i64/f32/f64) only.
Reference types (funcref, externref, anyref) are **not** carried
across the callback boundary — they stay in the wasm-side world.
This is deliberate:

- Keeps the primitive minimal
- Avoids the component-model canonical-ABI hair that reference
  types would introduce
- Matches Fiji's actual need (JIT install takes u32 + u32,
  returns u32)

Rich data passing is caller's problem: the guest can pack an
address into linear memory and pass an offset, or use a
capability handle-table. The primitive stays lean.

## Security analysis

The primitive changes the **shape** of how a component's
capabilities can be invoked, not the **set** of capabilities the
component has.

### Baseline

A component can already:

- `module-compile.from-binary` on arbitrary bytes
- `Instance::instantiate` an arbitrary wasm module
- Provide arbitrary shared memory / table via existing
  `linker.define-*`
- Execute wasm code that itself calls `wasm-func.call` on any
  handle the component obtained

The callback primitive doesn't grant new capability. It grants a
**new shape** for how wasm modules the component chose to run
can invoke the component's own logic.

### Opt-in on both sides

- **Registration side**: only components that explicitly call
  `define-func-with-callback` create callback surface. No
  ambient/implicit callback dispatch.
- **Reception side**: only components that export
  `handle-linker-callback` can receive dispatches. Registration
  from a component that doesn't export it fails at register-time
  with `callback-recipient-missing`.

Every component's participation is explicit. A component that
doesn't want this API surface is not affected by its existence.

### Capability model unchanged

The callback executes with the registering component's existing
capability set. No escalation, no new grant. Guarantees from
ADR-0004 (portable adapter owns capability semantics) hold: the
capability layer is untouched.

### DoS surface

A compromised component's callback can decline to return,
blocking the wasm thread. This is **the same DoS surface as any
other component export**: bounded by wasmOS's normal
execution-deadline enforcement.

### Cancellation and DoS

The Revision-3 cancel-token narrows this DoS surface: registrar,
deadline, and shutdown paths can all signal a stuck recipient to
unwind promptly, without waiting for the full deadline to
elapse. It does not eliminate the surface — recipients that
never poll `is-cancelled` still run to deadline trap, so the
worst case is unchanged. But cooperative recipients (the
conformance-tested majority) shorten cancel-to-drop latency to
their polling cadence, which is the primary lever the embedder
has for keeping shutdown bounded. `cancel-inflight-callback` is
scoped to the registrar (or its delegate) to prevent hostile
components from spuriously cancelling other components'
callbacks.

### Wasmtime precedent

`wasmtime::Linker::func_wrap` is the direct analogue at the
wasmtime crate level. Every major wasmtime embedder — Deno,
Fastly, Fermyon, CloudFlare Workers, JVM-in-wasmtime — relies on
this shape. Multi-year track record without categorical security
regressions specific to callback registration.

### Not a sandbox escape

Component boundary is intact:

- Callback code runs on the component's side of the boundary,
  under component-model rules
- Wasm code runs on wasm's side, under wasmtime's sandbox
- Args + results cross by copy (numeric val types), not by
  shared reference
- No handle to the component-model canonical ABI is exposed to
  the wasm side

The wasm module cannot use the callback to reach any part of
wasmOS the component isn't already permitted to reach.

### Design principle for reviewer to hold

**"Nothing about this primitive should let component X reach a
resource X wasn't already granted."** If review turns up a way,
the primitive design is wrong; adjust. The security ADRs
(ADR-0011 capability-authority, ADR-0021 host-capability-authority)
remain load-bearing.

## Invocation slice recon

Prototype implementation progressed cleanly through:

1. Registry field on `HostState` + `with_callback_recipient` builder
2. `resolve-callback-recipient` real lookup
3. `define-func-with-callback` cap validation, sig validation,
   `wasmtime::FuncType` construction, `linker.func_new` registration
4. Closure marshalling args (`wasmtime::Val` → `callback-val`)

The remaining piece — actually invoking the recipient's
`handle-linker-callback` export from inside the closure — has an
open architectural question that ADR review needs to resolve. The
closure runs in `Caller<'_, GuestStoreState>` (nested-store
context). The recipient is a component instance in
`Store<HostState>` (outer store). Reaching the outer store from
inside the closure needs one of:

### Path (a) — unsafe raw-pointer capture

At the entry to `HostLinker::instantiate` (the sync host-call that
drives nested wasm), bind a raw pointer to the outer
`Store<HostState>` into a thread-local. The closure dereferences
that pointer during dispatch. Cleanup happens on `HostLinker::
instantiate` return (including panic — RAII guard).

Invariants:
- The outer store IS on the callstack during nested wasm execution
  (nested wasm runs synchronously inside the outer host-call), so
  the raw pointer is guaranteed valid for the closure's lifetime.
- Only ONE nested-wasm execution runs on a given thread at a time
  (wasmtime is not multi-threaded per store), so thread-local is
  safe.

Concerns:
- `unsafe` code with subtle lifetime invariants; needs careful
  review.
- Requires wasmtime's per-store reentrancy check to be per-store
  (not per-thread) — otherwise the outer store is "in a host call"
  and calling the recipient's export traps. Empirical verification
  needed; wasmtime's current documentation is unclear.

### Path (b) — async-yield architecture

Convert the closure to `func_new_async`. Inside, the closure
`.await`s a future that dispatches to the recipient on the outer
store. The outer runtime is polling; when the closure yields, the
outer runtime notices a "pending recipient dispatch" on the store,
runs it, wakes the closure.

Concerns:
- Requires the ENTIRE chain to be async: outer wasmtime with
  `async_support(true)`, `HostLinker::instantiate` becomes async,
  the guest's `linker.instantiate` invocation is async, all
  wasmos deployments running language runtimes bear the async
  cost.
- Recipient dispatch happening while the outer runtime holds
  `&mut HostState` (currently in the sync host-call chain) is
  still a borrow-check problem — needs additional plumbing so
  the outer runtime "releases" the host-state borrow at the yield
  point.

### Path (c) — collapse to `linker.define-func`

Redefine: the "recipient" is a wasm-func handle the registrar
obtained by pre-instantiating a helper wasm module in its own
nested wasmtime. This is just `linker.define-func` (already
exists at v0.10.0). No new primitive needed.

Concerns:
- The recipient loses access to `host:wasmtime` — a raw wasm
  module cannot reach component-model imports. For Fiji's JIT
  case, the recipient needs to compile+install wasm modules via
  `host:wasmtime`; a raw wasm module cannot do that.
- Reduces the primitive's expressive power. May still be viable
  for language runtimes whose callback needs are purely
  compute-in-wasm (e.g. a JIT tier-up decision that doesn't
  itself trigger further compilation).

### Recommended review decision

Path (a) is the most direct for the ADR's driving use case
(Fiji's JIT). Path (b) is the architecturally cleanest but
requires substantial rework. Path (c) doesn't need the ADR at
all and can be documented as a separate pattern for callback
cases that don't need host:wasmtime access.

The prototype (WIT + registration + marshalling) is coherent
enough for review against any of the three paths. The choice
between them is the primary open question for reviewers.

### Path (a) prototype landed (2026-09-12)

A supplementary recon fork verified path (a)'s soundness against
wasmtime v48 sources:

- **Naive raw pointers = UB** by Rust's aliasing rules
  (`StoreContextMut<'a, T>` is `#[repr(transparent)]` over
  `&'a mut StoreInner<T>` with `pub(crate)` constructors —
  `src/runtime/store/context.rs:12-21`).
- **Wasmtime has the audited pattern in-tree**:
  `src/runtime/component/concurrent/tls.rs` — scoped-borrow TLS
  with a `Taken` flag preventing recursive access, RAII cleanup.
  Wasmtime uses it to bridge `&mut Store` across `Future::poll`
  boundaries where the future signature doesn't allow the store
  as a parameter. Same structural problem as
  nested-wasm-closure → outer-store dispatch.
- **Reentrancy is per-Instance/VMContext, not per-Store**
  (`src/runtime/vm/instance.rs:284-340`). The two-component
  model in this ADR's Revision 2 is load-bearing: because the
  recipient's Instance is not on the stack when the closure
  fires, calling its export is a fresh entry, not a reentrant
  call.
- **No public wasmtime back-channels** (`Store::call_hook`,
  `epoch_deadline_callback`, etc.) provide cross-store dispatch;
  they're per-store observation/interruption only.

Wasmos reimplements the pattern in `src/callback_dispatch_tls.rs`
(~250 lines including safety commentary + tests) — same shape as
wasmtime's `tls.rs` but keyed on `Store<HostState>`. 5 unit tests
verify:
- `TryGet::None` when `set` was never called
- `TryGet::Some` inside a `set` scope
- `TryGet::Taken` when a nested `get` on the stack holds the borrow
- Panic on recursive `get`
- Panic on `get` without prior `set`

The linker-callback closure in `src/host_wasmtime_component.rs`
now integrates the TLS: on invocation it calls `try_get`, which
either dispatches into the outer store (Some branch) or traps
with the appropriate `None` / `Taken` diagnostic.

Three pieces remain to complete the invocation slice (third
added by Revision 3):

1. **Canonical-ABI codec** for `callback-val` ↔
   `wasmtime::component::Val`. Once landed the Some branch calls
   `recipient_instance.get_func(&mut outer_store,
   "host:wasmtime/callback-recipient@0.11.0",
   "handle-linker-callback").call(...)` and returns results.
   Codec must also handle the new `borrow<cancel-token>`
   argument — a resource handle, not a numeric val — so the codec
   scope is wider than Revision 2 assumed.
2. **Embedder wire-up**: the wasmos-runtime v48 adapter's
   `Instance::call_wasi_command` (and equivalents in v46/edge)
   must wrap its `&mut Store<HostState>` with
   `callback_dispatch_tls::set(&mut store, || …)` around each
   poll of the guest future. Wasmtime's async holds `&mut store`
   inside the returned future, so the wrap needs to happen at
   the outermost guest-invocation frame the embedder controls.
3. **Cancel-token plumbing** (Revision 3). For each dispatch,
   allocate a `CancelToken { flag: AtomicBool }` on the outer
   store, expose it as a resource handle to the recipient, and
   wire three trip sources:
   - `linker.cancel-inflight-callback` sets the flag directly
     (registrar-authority check gates the entry point).
   - The v48 adapter's epoch-deadline callback trips every
     in-flight token on the store before returning
     `UpdateDeadline::Continue(0)` — so the recipient sees
     `is-cancelled=true` on its next poll, ahead of the
     `Trap::Interrupt` surfacing.
   - `Store::drop` (shutdown) walks its `CallbackRegistry` and
     trips every in-flight token; the drop itself blocks on
     recipient unwind up to a bounded shutdown timeout, then
     force-drops the store.
   Registry keyed by `(component_id, callback_id, dispatch_seq)`;
   the `dispatch_seq` distinguishes concurrent dispatches of the
   same registered id.

None are design questions anymore — all three are engineering
work with known shape. Reviewer sign-off on the security posture
of the TLS unsafe (see `src/callback_dispatch_tls.rs` safety
commentary) and on the cancel-authority model (registrar-only
by default; §Open questions 8 tracks delegation) unblocks landing
them.

## Alternatives considered

### Alt 1 — Redesign guests to poll instead of use callbacks

Guests store compile requests in shared memory; the component
polls, does the work, writes results. Requires guest-side
substrate changes for every affected language runtime. Fiji's
substrate is frozen at `2253bed8`; the JVM-side rewrite alone
would be substantial. Doesn't scale to Python, Ruby, Endive.
Rejected: shifts complexity from wasmOS API to every guest, and
the ergonomics are poor.

### Alt 2 — Rust-side embedder path (Fiji's Path B)

Language runtime keeps embedding wasmtime directly via a Rust
binary (`fiji-shell`), re-linked against `wasmos-runtime-select`
as a library dep instead of raw wasmtime crates. Preserves
existing JIT wire-in with no new primitive. **Loses the "language
runtime is a wasmOS workload" property.** The wasmOS primary-host
commit (fiji-0.6.0-rc1) treats Fiji as a workload; this
alternative walks that back for the JIT-enabled variant.

Reasonable as a **fallback**; not a replacement for the primitive
because it doesn't solve the more general "language-runtime-as-
component" architecture wasmOS aims for.

### Alt 3 — Dual-ship (Fiji's Path C)

Ship interpreter-only-in-wasmos alongside JIT-in-native-embedder.
Same architectural regression as Alt 2 with less clean
semantics. Rejected as a permanent posture; may be a
transitional stance while this ADR is under review.

### Alt 4 — Do nothing

Language runtimes stay outside wasmOS's hosting model. The
architectural pillar of "wasmOS hosts everything as components"
weakens; the JVM/Python/Ruby workload class becomes second-class.
Rejected as a permanent posture; the class is important.

## Implementation

### Rollout window

- Introduce in `host:wasmtime@0.11.0`. Do not backport to
  `0.10.0` LTS. Per ADR-0029, 0.10 is the stability channel;
  0.11 is the additions-only starter. Components can migrate at
  their own pace.
- Adapter support: land in `runtime/wasmtime/v48` first (current
  primary adapter at `wasmtime 48.0.1`). `runtime/wasmtime/v46`
  and `runtime/wasmtime/edge` follow as their wasmtime versions
  admit it. WAMR and V8/workerd adapters get separate follow-up
  ADRs — the shape may differ per backend.

### Wasmtime v48 impl sketch

```rust
// In runtime/wasmtime/v48/src/host_state.rs
struct CallbackRegistration {
    component_id: ComponentId,   // registering component
    callback_id: u64,            // guest-supplied
    param_types: Vec<ValType>,
    result_types: Vec<ValType>,
}

// In runtime/wasmtime/v48/src/linker.rs
fn define_func_with_callback(...) -> Result<()> {
    let sig = FuncType::new(param_types, result_types);
    self.inner.func_new(&module, &name, sig, move |caller, args, results| {
        // dispatch back to component
        let component = registry.get(component_id)?;
        let vals = args_to_callback_vals(args);
        let out = component.handle_linker_callback(callback_id, vals)?;
        callback_vals_to_results(out, results)?;
        Ok(())
    })?;
    Ok(())
}
```

Trap propagation: `err(msg)` from the component maps to a
`wasmtime::Trap` with a `LinkerCallbackError { msg }` payload
the guest sees as a normal trap.

### Verification

Conformance suite additions in
`runtime/conformance/tests/linker_callback/`:

- **register-then-invoke**: component registers callback,
  instantiates trivial wasm that calls it, gets result
- **signature-mismatch**: component registers with (i32) → i32,
  wasm imports (i64) → i32, instantiate fails with type error
- **callback-recipient-missing**: component without the export
  tries to register, gets `callback-recipient-missing`
- **cross-component-no-hijack**: X registers on linker L, hands
  L to Y, Y instantiates; dispatches route to X, not Y
- **trap-propagation**: callback returns `err(msg)`, wasm sees
  trap carrying msg
- **deadline-consumption**: long callback consumes caller's
  budget
- **cancel-registrar-initiated**: registrar calls
  `cancel-inflight-callback` while recipient is polling; recipient
  observes trip, returns `err("cancelled")`, wasm sees trap
- **cancel-deadline-precedence**: deadline expires while
  recipient is polling; token trips before deadline trap surfaces;
  recipient's cancelled-return is what wasm sees, not a raw
  deadline trap
- **cancel-shutdown-unwind**: store shutdown while callback
  in-flight; token trips, recipient unwinds, store drops within
  bounded time
- **cancel-non-polling-recipient**: recipient ignores token;
  callback runs to deadline; deadline trap surfaces as before
  (baseline behavior preserved)
- **cancel-cross-component-rejection**: non-registrar calls
  `cancel-inflight-callback`, gets `callback-not-owned`

### Fiji integration (informative, not part of this ADR)

Once landed, Fiji's `fiji-jit-loader-host-adapter/` component
(scaffolded in fork
`doctrine/forks/jit-via-host-wasmtime-2026-09-11/`) can:

1. Register `env.fiji_jit_instantiate_into_table` via
   `define-func-with-callback` with `param-types=[i32, i32]`,
   `result-types=[i32]`
2. Compile substrate + instantiate against the linker
3. Handle dispatches in `handle-linker-callback`: read bytes
   from substrate memory (via `wasm-memory.read`),
   `module-compile.from-binary`, instantiate against a
   sub-linker sharing substrate's memory + table, grow the
   table with the inner `jit_func`, return install index

Path A becomes implementable. `~/git/fijivm/doctrine/forks/
jit-via-host-wasmtime-2026-09-11/p0-log.md` "Options carried
forward" collapses to this route once the primitive lands.

## Open questions for review

1. **Callback ID collision handling**. If a component registers
   twice with the same `callback-id`, is that an error at
   register time, or silent shadowing, or last-write-wins? Spec
   says nothing today.

2. **Callback holding a `borrow<store>`**. Can `handle-linker-callback`
   receive a `borrow<store>` argument so it can call
   `wasm-memory.read` on the caller's memory? Or does the
   component reach the store via its own held handle? The former
   is more ergonomic; the latter is safer against accidental
   store leaks.

3. **Interaction with `linker.define-shared-memory`**. If a
   callback needs to access the caller's memory *and* the memory
   is a `shared-memory`, are there additional constraints?
   Probably not — the callback runs while the wasm thread is
   suspended so the shared-memory can't be concurrently mutated
   from other wasm threads — but worth documenting.

4. **Non-wasmtime adapter support**. WAMR's `wasm_runtime_register_natives`
   is analogous, so the semantics likely map. V8/workerd doesn't
   have a direct analogue — the primitive may need to be
   adapter-optional (guests declare "requires
   linker-host-callback" as a feature, and adapters that don't
   support it refuse to load).

5. **ABI extension for reference types**. Deliberately excluded
   at v0.11. If a future use case demands `funcref` passing
   (e.g. a language runtime that wants to register callbacks
   receiving other funcref args), a follow-up ADR revisits.

6. **Cancel-token propagation across nested dispatches**.
   Revision 3 gives each dispatch its own token (Semantics
   §Cancellation Nested dispatch). Should cancellation of the
   outer dispatch also automatically trip the inner token, or is
   the current "each dispatch owns its own; propagation happens
   naturally via `err("cancelled")` bubbling" shape sufficient?
   Automatic propagation is more responsive for deeply-nested
   recipient chains (Fiji's JIT hitting a compile-during-compile
   path); the current shape is simpler and matches the
   one-dispatch-one-token invariant. Worked example needed
   either way.

7. **Cancel-token cadence expectations in the recipient
   contract**. §Cancellation names "~1ms bounded work may
   ignore" as the safe-point rule of thumb. Is that a MUST, a
   SHOULD, or informative-only? Downstream deployments will
   want a testable answer — recipients whose worst-case work
   exceeds bounded should be catchable at conformance-suite
   time, not at incident time.

8. **`cancel-inflight-callback` delegation model**. The WIT
   says non-registrars are rejected with `callback-not-owned`.
   Should there be an explicit delegation call
   (`grant-cancel-authority(callback-id, component-cap)`) so the
   registrar can hand a specific id's cancel authority to a
   supervisor component? Or does the registrar-only rule cover
   every real use case? Fiji doesn't need delegation; other
   language runtimes might.

## Rollout

- v0.11 lands with the primitive, callback-recipient interface,
  conformance tests
- fijivm's JIT fork completes P1-P3 against v0.11
- Community language-runtime consumers (Python-on-wasm, Ruby,
  Endive) migrate as needed
- v0.10 LTS remains unchanged; components that need the primitive
  bump to v0.11 explicitly

## Doctrine

**Language runtimes are a first-class workload class for wasmOS.**
The 0.6-rc1 primary-host commit for Fiji established that at
the workload boundary. This ADR extends the same principle into
the substrate boundary: language-runtime substrates that need
round-trip host cooperation with their JIT / interpreter loops
get a first-class primitive to satisfy that need without
walking back to native embedding.

**The security model stays the same shape.** The primitive
changes what a component can do with capabilities it already
has; it doesn't grant new ones. Every reviewer should confirm
that from their angle before accepting.
