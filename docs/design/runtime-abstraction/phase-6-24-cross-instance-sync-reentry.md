# Phase 6.24 — cross-instance sync reentry primitive

**Status:** design (2026-09-22). Sibling to Phase 6.22
([phase-6-22-async-safe-reentry.md](phase-6-22-async-safe-reentry.md)).

**Owner:** ADR-0029 track.

**Depends on:** `SyncRuntime` / `SyncInstance` facade (wasmos commit
`a98bc76b`); `RuntimeConfig::allow_host_callback_reentry` (Phase 6.22
follow-up, wasmos commit `024a3b4a`).

## Problem

Phase 6.22 shipped `ReentryCapability::call_export_sync` — sync
reentry from a host handler back into the SAME `SyncInstance` that
dispatched it. Ducklink's `primary_nested_exec` needs something the
same primitive explicitly does not cover:

> "Only reaches back into the SAME instance that dispatched this
> host handler. Reentry across instances is a separate future
> primitive."
> — `ReentryCapability` docstring, `runtime/api/src/host_imports.rs`

The ducklink flow is CROSS-instance:

- **Layer 1** — `HostState::execute` drives
  `core.sync_inst.call_export(execute)`.
- **Layer 2** — the core guest calls its `callback-dispatch` host
  import; the handler dispatches into the EXTENSION component via
  `ext.sync_inst.call_export(call-scalar)` (a **different**
  `SyncInstance`).
- **Layer 3** — the extension guest calls its
  `duckdb:extension/nested-exec` host import; the handler wants to
  run SQL on the CORE (layer 1's instance).

The `ctx` inside layer 3's handler yields a `ReentryCapability`
bound to the EXTENSION instance (layer 2's), not the core.
Same-instance reentry solves nothing for this flow.

Today ducklink sidesteps the gap with an `unsafe fn
primary_nested_exec` that stashes raw `*mut Store<CoreStoreState>` +
`*const wasmtime::component::Instance` pointers into a
`thread_local!` `Cell` at layer 1 and dereferences them at layer 3.
That works only because ducklink's core store today is a **direct**
`wasmtime::Store<CoreStoreState>` — not a wasmos `SyncInstance`. The
[path-b-closure-plan.md](../../../../../ducklink/docs/path-b-closure-plan.md)
Slice 2+3+4.3 flips the core store to `SyncInstance` and immediately
loses those raw pointer types. Without a wasmos-side primitive
replacing them, `primary_nested_exec` cannot land as-written on top
of `SyncInstance`, and the migration is blocked.

Following the "fix real gaps in wasmos properly, not on consumer
side" guidance, the answer is to expose a small, well-scoped wasmos
primitive that supports the cross-instance sync reentry pattern.

## Scope

Cross-instance **sync** reentry only. The async case is not covered
— async cross-instance reentry has additional concerns (task-local
storage, work-stealing schedulers, cross-runtime `block_on`) that
the sync case sidesteps by pinning to one OS thread throughout.

Same-instance reentry stays with `ReentryCapability::call_export_sync`
(Phase 6.22). Consumers who only need same-instance reentry do not
touch this new surface.

Applies to any consumer with a sync callback-driven pipeline that
spans two or more `SyncInstance`s and needs to reach back into an
earlier layer from a deeper one — not just ducklink. Other
candidate consumers (girder's manager-of-managers wiring;
webmachine-execd's nested driver invocations) could adopt the same
primitive if their flows evolve to need it.

## Non-goals

- Async cross-instance reentry (deferred).
- Cross-adapter reentry (v48 only for now; wasmedge / wamr adapters
  can provide their own equivalent if the workload materialises).
- Cross-thread reentry (the primitive is single-thread-pinned; the
  target `SyncInstance` must be quiescent on the same OS thread
  that will dispatch through the raw handle).
- Cross-process reentry (out of scope for the runtime abstraction).
- A "safe" wrapper around the raw pointer pattern (the pointer's
  liveness invariant is inherently unsafe; the design admits that
  and confines the unsafety to a small primitive).

## Preconditions

**Discovery during implementation (2026-09-22):** unlike Phase
6.22's same-instance reentry, the cross-instance primitive
**does not require** `RuntimeConfig::allow_host_callback_reentry
= true`. It works under the default async component-model config
too. The reason: wasmtime's `may_enter` gate is tracked per
component instance. When target's host handler fires, the TARGET
instance is entered — but the SOURCE instance (a different
`SyncInstance`) has no "already-entered" state, so `may_enter` on
the source has no reason to reject the nested entry.

This is a genuinely stronger guarantee than the same-instance
primitive. Consumers who need cross-instance sync reentry (like
ducklink's `primary_nested_exec`) don't have to trade away
`wasm_component_model_async` / concurrency support / streams /
futures / component-model threading. All those features stay
available.

`tests/cross_instance_sync_reentry.rs::cross_instance_sync_reentry_works_under_default_config`
locks this behaviour.

## Proposed API

A single new type on the v48 adapter, `SyncCrossInstanceHandle`,
plus one unsafe accessor on `SyncInstance`:

```rust
// In wasmos_runtime_wasmtime_v48

/// Adapter-internal raw handle for cross-instance sync reentry.
/// Snapshotted from a source `SyncInstance` via
/// [`SyncInstance::cross_instance_reentry_handle`]; dereferenced
/// from a sync host handler running on a DIFFERENT `SyncInstance`
/// to dispatch an export on the source.
///
/// `Copy` so consumers can freely stash the handle in TLS,
/// per-frame RAII guards, etc.
#[derive(Clone, Copy)]
pub struct SyncCrossInstanceHandle {
    // Opaque to the consumer — carried as fixed-size fields so the
    // Copy derive works without exposing wasmtime types on the API.
    store_ptr: *mut wasmtime::Store<crate::host_state::AdapterHostState>,
    instance:  wasmtime::component::Instance,
    adapter_id: &'static str,
}

// SAFETY: the handle is a bag of raw pointers; the invariants that
// make it safe are documented on the accessor and use methods, not
// on the type. It is Send + Sync only by convention (single-thread
// pin is required by dispatch).
unsafe impl Send for SyncCrossInstanceHandle {}
unsafe impl Sync for SyncCrossInstanceHandle {}

impl SyncCrossInstanceHandle {
    /// Dispatch a nested guest export on the source `SyncInstance`
    /// synchronously. Semantics match
    /// [`SyncInstance::call_export`] with resource marshalling
    /// delegated to the caller's [`ExportResourceTable`] — matches
    /// the shape ducklink's `sync_export_bridge::call_export_with_resources`
    /// entry point already uses.
    ///
    /// # Safety
    ///
    /// - The source `SyncInstance` must still be alive.
    /// - The source `SyncInstance` must be QUIESCENT (no
    ///   `call_export` in progress on it) at the moment this method
    ///   is invoked.
    /// - This call must happen on the same OS thread that would
    ///   drive `SyncInstance::call_export` on the source directly.
    /// - No other `&mut Store` / `&Instance` borrow may be active
    ///   on the source at dispatch time.
    /// - (Unlike Phase 6.22's same-instance reentry, this does NOT
    ///   require `allow_host_callback_reentry = true` on the
    ///   source — see "Preconditions" above.)
    ///
    /// Violating any invariant is UB.
    pub unsafe fn call_export_sync(
        &mut self,
        interface: Option<&str>,
        method: &str,
        args: &[wasmos_runtime_api::Value],
        resources: &mut crate::sync_export_bridge::ExportResourceTable,
    ) -> wasmos_runtime_api::RuntimeResult<Vec<wasmos_runtime_api::Value>> {
        use wasmtime::AsContextMut;
        let store: &mut wasmtime::Store<_> = &mut *self.store_ptr;
        crate::sync_export_bridge::call_export_with_resources(
            store.as_context_mut(),
            &self.instance,
            interface,
            method,
            args,
            resources,
        )
    }
}

impl SyncInstance {
    /// **Adapter-internal, unsafe** primitive for cross-instance
    /// sync reentry. See
    /// `docs/design/runtime-abstraction/phase-6-24-cross-instance-sync-reentry.md`.
    ///
    /// Snapshots opaque raw handles into this instance's underlying
    /// wasmtime store + component instance. Consumers typically
    /// stash the returned handle in TLS at the top of a callback
    /// pipeline (via an RAII guard) and read it back from a deeper
    /// host handler on a different `SyncInstance` to dispatch a
    /// nested export on this one.
    ///
    /// # Safety
    ///
    /// See `SyncCrossInstanceHandle::call_export_sync`.
    pub unsafe fn cross_instance_reentry_handle(
        &mut self,
    ) -> SyncCrossInstanceHandle;
}
```

The dispatch surface reuses `sync_export_bridge::call_export_with_resources`
verbatim — the existing escape-hatch bridge is exactly the right
mechanism; the primitive just makes reaching it from a
`SyncInstance` a supported wasmos operation rather than a
consumer-side raw-pointer stunt.

## Adapter (v48) implementation

The implementation is a thin accessor. Sketch:

```rust
impl SyncInstance {
    pub unsafe fn cross_instance_reentry_handle(&mut self) -> SyncCrossInstanceHandle {
        // WasmtimeInstance is the concrete InstanceImpl underneath.
        // Reach through the trait object to its fields. Adapter-crate
        // access to the pub(crate) fields is straightforward.
        let wt: &mut crate::instance::WasmtimeInstance =
            self.inner.downcast_wasmtime_mut();
        SyncCrossInstanceHandle {
            store_ptr: &mut wt.store as *mut _,
            instance:  wt.raw,
            adapter_id: super::ADAPTER_ID,
        }
    }
}
```

The `Instance` wrapper in `wasmos_runtime_api` doesn't currently
expose downcast — this is added as an `InstanceImpl`-level method
(`fn as_wasmtime_v48_raw(&mut self) -> Option<&mut dyn Any>`) so
the adapter can reach its concrete impl. Alternative: a private
`WasmtimeV48Instance` extension trait on the adapter side that the
adapter-crate's Instance handling makes accessible without touching
the API surface.

Instance idle-ness is not checked at dispatch — that is on the
consumer. wasmtime will trap `CannotEnterComponent` if the target is
somehow non-idle (or if `may_enter` catches it), so the invariant
violation surfaces as a `RuntimeError` rather than UB in the common
"instance is actually running" mistake.

## Consumer migration (ducklink `primary_nested_exec`)

Ducklink swaps the raw-pointer fields on `PrimaryReentry`:

```rust
// BEFORE (Slice 3 pre-migration)
#[derive(Clone, Copy)]
struct PrimaryReentry {
    store:    *mut Store<CoreStoreState>,
    instance: *const wasmtime::component::Instance,
    connection: wasmtime::component::ResourceAny,
}

// AFTER (Slice 3 post-migration)
#[derive(Clone, Copy)]
struct PrimaryReentry {
    handle: wasmos_runtime_wasmtime_v48::SyncCrossInstanceHandle,
    connection: wasmos_runtime_api::ResourceAny,
}
```

`primary_nested_exec` becomes:

```rust
unsafe fn primary_nested_exec(
    reentry: PrimaryReentry,
    sql: &str,
) -> Result<NestedExecResult, String> {
    let mut resources = ExportResourceTable::new();
    let conn_val = resources.register(reentry.connection);
    let mut handle = reentry.handle;
    let ret = handle.call_export_sync(
        Some(DATABASE_IFACE),
        "execute",
        &[conn_val, Value::String(sql.to_string())],
        &mut resources,
    ).map_err(|e| format!("nested-exec: primary call_execute trapped: {e}"))?;
    // ... unpack, unchanged from today ...
}
```

The `HostState::execute` snapshot site becomes:

```rust
let handle = unsafe { core.sync_inst.cross_instance_reentry_handle() };
let _reentry = PrimaryReentryGuard::set(PrimaryReentry {
    handle,
    connection: entry_handle,
});
```

The `unsafe fn` stays, and its safety comment reads roughly the
same — the primitive doesn't erase the unsafety, it just localises
it to a small wasmos-vetted surface with documented invariants.

## Alternatives considered

### A. Cross-instance reentry via a shared `ExecutionContext`

Have the consumer register both `SyncInstance`s against one
shared `ExecutionContext` at instantiate time, and expose a
`ctx.cross_instance_reentry(other_instance_id)` accessor on the
handler-side `HostCallContext`. Would produce a safe, no-unsafe API.

Rejected because: (1) it requires the consumer to structure both
instances under one context, which is a bigger refactor than
today's independent-SyncInstances model; (2) it would need to
solve the async case simultaneously (task-local scoping across
cross-instance boundaries), doubling design surface; (3) the
unsafe primitive matches ducklink's existing pattern exactly, so
migration is minimal.

Reconsider if a second consumer needs the pattern and the design
budget is available for the deeper solution.

### B. Extension of `sync_export_bridge` to accept a
`SyncInstance` directly

`sync_export_bridge::call_export_with_resources_via_sync_instance(
inst, ...)` internally reaches into the SyncInstance's fields.

Rejected because: (1) the API grows one function per bridge
variant instead of a stable handle type; (2) it hides the raw
pointer nature of the operation without changing the underlying
constraint (target must still be quiescent, single-threaded, etc.),
so the unsafety leaks anyway on the caller side.

### C. Restructure ducklink to avoid the pattern entirely

Land nested SQL on a sibling core with post-hoc replay to primary
(loses same-catalog visibility, breaks the fieldbook two-catalog
fix documented in `docs/nested-exec-direction-1-plan.md` §7.4).
Or reshape as an async yield (major reshape of extension guest
code contract).

Rejected because: (1) the consumer-side scope is huge; (2) other
consumers hitting the same cross-instance pattern would face the
same decision. A wasmos primitive keeps the runtime abstraction
honest about a pattern it factually supports.

### D. Bank the "Path B partial" scope (keep
`primary_nested_exec` as documented unsafe internal)

Retire direct wasmtime types from consumer files where possible,
retire the direct wasmtime Cargo dep, keep
`primary_nested_exec`'s raw-pointer TLS as internal-only.

Rejected because: the raw-pointer TLS **cannot** stay under
Slice 3's `CoreExecution → SyncInstance` swap. The pointer types
today are `*mut Store<CoreStoreState>` — that type disappears the
moment `CoreExecution` no longer holds a raw `Store`. So the
"partial" scope isn't actually less work; it needs the same
wasmos primitive to survive the swap.

## Implementation plan

Two small commits:

1. **Design doc** (this file). Committed first.
2. **Adapter implementation + tests.** Adds
   `SyncCrossInstanceHandle` + `SyncInstance::cross_instance_reentry_handle`
   in `runtime/wasmtime/v48/src/sync_runtime.rs`. Tests:
   - Round-trip: build two SyncInstances (with
     `allow_host_callback_reentry = true`); handle from A, dispatch
     inside a sync host handler installed on B; verify the export
     runs on A and returns.
   - Parity under default config: same round-trip with the config
     knob OFF; verifies cross-instance dispatch doesn't require
     the same-instance-reentry trade-off (see "Preconditions").
   - Compile-time assertion that the handle is `Copy + Send + Sync`.
   - Construction smoke test in the crate's own unit tests
     confirming the adapter-internal downcast plumbing works.

Then `state-of-the-abstraction.md` gets a Phase 6.24 entry.

Ducklink consumption is a separate arc (task #29 in the
path-b-closure task tracker).

## Open questions

- Should `SyncCrossInstanceHandle` carry a lifetime tied to the
  source `SyncInstance`? Would prevent use-after-drop at the type
  level. Downside: consumers can't stash the handle in
  `thread_local!` (lifetimes and TLS don't compose). Since the TLS
  stash is the whole point of the primitive, we skip the lifetime
  and rely on documented invariants. Reconsider if a lifetime-safe
  variant emerges as an obvious win.
- Should `adapter_id` be checked at dispatch time to reject a
  handle produced by a different adapter build? Defense in depth
  vs. an already-unsafe primitive. Cheap to add; punts on the exact
  identity string until impl time.
- Should the primitive also expose the tokio runtime handle so a
  consumer can `block_on` a targeted async operation on the source
  instance? Deferred until a consumer actually needs it — the sync
  path via `sync_export_bridge` covers the ducklink flow.

## Status

Landed 2026-09-22. Design doc committed at `958d5d66`; adapter
implementation + tests committed alongside this update.

### Follow-up

The default-config parity discovered during implementation is
the key result — cross-instance sync reentry doesn't need the
`allow_host_callback_reentry` trade-off, so ducklink can keep
`wasm_component_model_async` / concurrency support / streams /
futures available even after wiring the primitive. The
`Preconditions` section above reflects this; the same-instance
Phase 6.22 primitive keeps its config-knob requirement (their
`may_enter` constraints are different).
