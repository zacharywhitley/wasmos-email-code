# ADR 0031 — Linker host-callback primitive for `host:wasmtime`

- **Status:** Proposed (Revision 2 — 2026-09-12: two-component model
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
```

Add to a companion world file (`wit/callback-recipient.wit`):

```wit
package host:wasmtime@0.11.0;

/// Components that call `linker.define-func-with-callback` must
/// export this interface. Registration verifies the export exists;
/// components without it get `error::callback-recipient-missing`.
interface callback-recipient {
    use linker.{callback-val};

    /// Handle a linker-callback dispatch. `id` is whatever the
    /// component passed as `callback-id` at `define-func-with-callback`
    /// time. `args` matches the declared `param-types` in count and
    /// type; the returned list must match `result-types` or the host
    /// traps the caller.
    handle-linker-callback: func(
        id: u64,
        args: list<callback-val>,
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
resume.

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
