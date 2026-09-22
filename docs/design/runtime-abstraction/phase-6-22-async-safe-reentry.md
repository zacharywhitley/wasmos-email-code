# Phase 6.22 — async-safe host-callback reentry

**Status:** design (2026-09-21). No code yet. Deliverable for the
"primary-store reentry TLS async-safe redesign" gap flagged in the
[ducklink wasmos-migration-recipe](../../../../../ducklink/docs/wasmos-migration-recipe.md).

**Owner:** ADR-0029 track.

**Depends on:** `SyncRuntime` facade (wasmos commit `a98bc76b`) —
consumers on Path B who need reentry will reach it through this
same sync-over-async surface.

## Problem

The ducklink-host `HostState::execute` sets up a **primary-store
reentry TLS** (`PRIMARY_STORE_REENTRY` in
`lib.rs:3014`) before entering the guest core's `execute` export. If
a host-import callback (scalar / table / cast / aggregate) fires
deep inside that call and itself needs to run SQL against the same
DuckDB connection, `CoreServices::nested_exec` (`lib.rs:10246`) reads
the TLS and dispatches on the PRIMARY store via an
`unsafe fn primary_nested_exec` (`lib.rs:10343`):

```rust
unsafe fn primary_nested_exec(
    reentry: PrimaryReentry,
    sql: &str,
) -> Result<NestedExecResult, String> {
    let instance = unsafe { &*reentry.instance };
    let store: &mut Store<CoreStoreState> = unsafe { &mut *reentry.store };
    let mut resources = ExportResourceTable::new();
    let conn_val = resources.register(reentry.connection);
    let ret = call_export_with_resources(
        store.as_context_mut(),
        instance,
        Some(DATABASE_IFACE),
        "execute",
        &[conn_val, Value::String(sql.to_string())],
        &mut resources,
    )?;
    // ... unpack ...
}
```

`PrimaryReentry` holds:

```rust
#[derive(Clone, Copy)]
struct PrimaryReentry {
    store: *mut Store<CoreStoreState>,
    instance: *const wasmtime::component::Instance,
    connection: ResourceAny,
}
```

Two raw pointers, stashed in a `thread_local!` `Cell`, dereferenced
inside an `unsafe fn`.

### Why this can't move to async as-written

1. **Raw pointers across `.await`** — the wasmos-native
   `Instance::call_export` is `async fn`. If a host handler awaits
   with a `*mut Store<T>` in scope, the pointer's target may move
   (if the outer future is Pin-projected somewhere else on the
   heap), be freed (if the outer task is cancelled), or be aliased
   (if the executor migrates the task to another thread mid-await).
   Rust's memory model does not permit reasoning about `*mut T`
   across arbitrary suspension points.

2. **Thread-local storage across task migration** — a
   multi-threaded async executor (tokio's `rt-multi-thread`, the
   flavor `SyncRuntime` uses) migrates tasks between worker threads
   at await boundaries. A TLS set on thread A is invisible on
   thread B; a nested-exec dispatched after a migration would see
   `None` and route to the sibling core instead of the primary.

3. **RAII scope vs future scope** — `PrimaryReentryGuard::drop`
   restores the previous TLS entry when the guard falls out of
   scope. In async code, the "scope" is the future's lifetime, but
   awaits can suspend the future and the guard sits pinned across
   arbitrary durations while other tasks run on the same thread —
   any of which may also set the TLS.

The current design is sound under wasmtime's synchronous host-trap
frame semantics (the `unsafe` block's SAFETY comment names the exact
aliasing wasmtime permits between a `Caller<'a, T>`'s reborrow and
the outer `StoreContextMut`). It stops being sound at the moment
`call_export` becomes async.

## Non-goals

- Removing wasmtime as ducklink-host's underlying engine. The
  primary reason `primary_nested_exec` exists is that DuckDB
  callbacks need to run SQL back through the same connection, which
  requires re-entering the same store. That pattern remains valid
  in wasmos; only the *host-callback API shape* changes.
- Solving the "sibling core drifts from primary catalog" bug on the
  wasmos side. That's a ducklink-specific concern about which DB
  the nested SQL runs against.

## Proposed API

Add a `ReentryCapability` primitive to `wasmos-runtime-api`:

```rust
// wasmos_runtime_api::host_imports (or a new sibling module)

/// The adapter-facing hook. Every runtime adapter that supports
/// host-callback reentry implements this. The lifetime `'a` binds
/// the reborrow to the host handler's stack frame — analogous to
/// how wasmtime's `Caller<'a, T>` binds its store reborrow.
///
/// **Not object-safe consumed** — the async fn returns a Future,
/// and consumers hold this only inside their handler body. The
/// dyn dispatch flows through the wrapper `ReentryCapability`.
pub trait ReentryCapabilityImpl<'a>: Send {
    /// Same shape as [`Instance::call_export`], but reborrows the
    /// enclosing call_export's store context instead of taking
    /// `&mut Instance`. Ties the returned future's lifetime to
    /// `'a` so the borrow of the enclosing store is preserved.
    fn call_export<'b>(
        &'b mut self,
        name: &'b str,
        args: &'b [Value],
    ) -> Pin<Box<dyn Future<Output = RuntimeResult<Vec<Value>>> + Send + 'b>>
    where 'a: 'b;
}

/// Consumer-facing wrapper. Handed out by
/// [`HostCallContext::reentry`] inside a host handler that was
/// dispatched from a call_export supporting reentry.
pub struct ReentryCapability<'a> {
    inner: Box<dyn ReentryCapabilityImpl<'a> + 'a>,
}

impl<'a> ReentryCapability<'a> {
    /// Nested guest-export dispatch. Reborrows the enclosing
    /// call_export's store context. The returned future must
    /// complete before this handler returns — the store reborrow
    /// is invalid after the handler yields control back.
    pub async fn call_export(&mut self, name: &str, args: &[Value])
        -> RuntimeResult<Vec<Value>>
    {
        self.inner.call_export(name, args).await
    }
}
```

Extend `HostCallCtxImpl` with an opt-in accessor:

```rust
pub trait HostCallCtxImpl {
    // ... existing methods ...

    /// Returns a reentry capability if the enclosing dispatch
    /// context supports nested guest-export calls. Adapters that
    /// don't support reentry (e.g. a WAMR adapter with no `Caller`
    /// equivalent) return `None`, and consumers who reach for
    /// reentry there get a clean `RuntimeError::CapabilityUnavailable`
    /// via the wrapper's error surface (see below).
    ///
    /// Default returns `None` so existing adapters compile
    /// unchanged.
    fn reentry_capability<'a>(&'a mut self) -> Option<ReentryCapability<'a>> {
        None
    }
}
```

Consumer surface on `HostCallContext`:

```rust
impl<'a> HostCallContext<'a> {
    /// Attempt to obtain a reentry capability. Returns
    /// `Err(RuntimeError::CapabilityUnavailable)` when the current
    /// adapter or dispatch context doesn't support reentry. Prefer
    /// this to raw `Option` at the consumer surface so unsupported
    /// paths surface as a typed error instead of a silent skip.
    pub fn reentry(&mut self) -> RuntimeResult<ReentryCapability<'_>> {
        self.inner.reentry_capability()
            .ok_or_else(|| RuntimeError::CapabilityUnavailable(
                CapabilityId::new("wasmos:host-callback-reentry")
            ))
    }
}
```

New capability id (`wasmos:host-callback-reentry`) advertised by
adapters that support the primitive — same declarative-vs-runtime
pattern as `wasmos:async` / `wasmos:epoch-interruption`.

## Adapter (v48) implementation

The wasmtime v48 adapter's `HostCallCtxAdapter` (in
`runtime/wasmtime/v48/src/host_imports.rs`) already holds the
`StoreContextMut<'a, AdapterHostState>` that IS the reentry
capability. Extend it:

```rust
pub(crate) struct HostCallCtxAdapter<'a> {
    store: wasmtime::StoreContextMut<'a, AdapterHostState>,
    /// The current instance handle. `wire_host_imports` populates
    /// this so a host handler can call back into the same instance
    /// that dispatched to it. Wraps a `wasmtime::component::Instance`
    /// (which is `Copy`, so no lifetime plumbing).
    instance: wasmtime::component::Instance,
}

impl<'a> HostCallCtxImpl for HostCallCtxAdapter<'a> {
    fn reentry_capability<'b>(&'b mut self) -> Option<ReentryCapability<'b>> {
        Some(ReentryCapability {
            inner: Box::new(WasmtimeReentryCapability {
                store: self.store.as_context_mut(),
                instance: self.instance,
            }),
        })
    }
}

struct WasmtimeReentryCapability<'b> {
    store: wasmtime::StoreContextMut<'b, AdapterHostState>,
    instance: wasmtime::component::Instance,
}

impl<'b> ReentryCapabilityImpl<'b> for WasmtimeReentryCapability<'b> {
    fn call_export<'c>(
        &'c mut self,
        name: &'c str,
        args: &'c [Value],
    ) -> Pin<Box<dyn Future<Output = RuntimeResult<Vec<Value>>> + Send + 'c>>
    where 'b: 'c
    {
        Box::pin(async move {
            let func = crate::instance::resolve_export(
                &self.instance,
                &mut self.store,
                name,
            )?;
            crate::instance::invoke_func(
                func,
                &mut self.store,
                args,
            ).await
        })
    }
}
```

The lifetimes bind the reborrow to `HostCallCtxAdapter`'s own
frame: while the handler holds a `ReentryCapability<'b>`, it can't
give up ownership of `HostCallContext` (borrow-checker enforces
this). Once the reentry future completes, the borrow releases.
No raw pointers; no TLS.

`wire_host_imports` populates `HostCallCtxAdapter::instance` with
the wasmtime `Instance` it built during instantiation — the same
one `Instance::call_export` uses. That's already known at
`wire_host_imports` time (it drives the resource-type auto-
registration walk).

## Consumer migration (ducklink `primary_nested_exec`)

Retire:

- `thread_local! static PRIMARY_STORE_REENTRY` (lib.rs:3014-3017)
- `struct PrimaryReentry` (lib.rs:3019-3024)
- `struct PrimaryReentryGuard` + its `impl` (lib.rs:3032-3047)
- `unsafe fn primary_nested_exec` (lib.rs:10343-10385)
- The `PrimaryReentryGuard::set` call in `HostState::execute`
  (lib.rs:9036-9042)
- The TLS read in `CoreServices::nested_exec`
  (lib.rs:10247-10254)

Replace with:

- A field on `CoreStoreState` recording the primary connection
  (`entry_connection: Option<ResourceAny>`, set at `open` time,
  cleared on close). Read via `ctx.consumer_state::<CoreStoreState>()`.
- In `nested_exec`, obtain a reentry capability via
  `ctx.reentry()` and call
  `reentry.call_export(DATABASE_IFACE#execute, &[conn, sql]).await`.
  The connection resource comes from `entry_connection`.

The whole reentry path becomes ~10 lines of straight-line async
code with no `unsafe` and no TLS.

Downstream implication: `nested_exec` needs `&mut HostCallContext`,
which means callers up the chain need to thread it. The scalar /
table / cast / aggregate host-callback dispatch sites in lib.rs
already receive a `HostCallContext` (that's how wasmos-native host
handlers work); the reentry is threaded through their existing ctx
argument.

## Alternatives considered

### A. `task_local!` (tokio task-local storage)

Fixes the thread-migration bug but not the raw-pointer soundness
problem. A `*mut Store<T>` held across an await is UB regardless of
where it's stored.

### B. Message-passing via channel

Host handler posts SQL to a channel; primary loop drains between
awaits.

Rejected: the host handler runs SYNCHRONOUSLY inside a wasmtime host
trap frame. The primary loop is blocked on that call — it can't
drain a channel. A message-passing design would need a completely
different callback model (async host-import that yields back to
the primary loop, which then dispatches the nested exec and resumes
the host-import future with the result). Feasible but requires
redesigning DuckDB's synchronous callback contract, which is out of
scope.

### C. Wasmos exposes wasmtime `Caller` type directly

Reject: violates the ADR-0029 "no wasmtime types in the public API"
rule. The whole point of the abstraction is that consumers don't
see `wasmtime::Caller` (or any other wasmtime type) on the wasmos
surface.

### D. Wrap the raw pointers behind a `RawStorePtr` wasmos type

Reject: still unsound. Wrapping unsound raw pointers in a nominal
type doesn't make them safe. The API would still require an
`unsafe fn use_reentry(RawStorePtr) -> ...` at the consumer surface.

## Implementation plan

1. **Wasmos side** (~1-2 days):
   - Add `ReentryCapability` + `ReentryCapabilityImpl` to
     `wasmos-runtime-api::host_imports`.
   - Add `reentry_capability()` to `HostCallCtxImpl` (default `None`).
   - Add `reentry()` to `HostCallContext` (returns `RuntimeResult`).
   - Add `wasmos:host-callback-reentry` capability id.
   - v48 adapter: implement `WasmtimeReentryCapability`, populate
     `HostCallCtxAdapter::instance`, wire into
     `wire_host_imports`'s host-handler dispatch closures.
   - Unit test: a minimal component that imports a `host-noop-cb`
     import and calls it during its own `run` export; the host
     handler uses reentry to call a second export on the same
     instance. Verifies the reborrow works.

2. **SyncRuntime side** (~1 hour):
   - `SyncInstance::call_export` already uses `block_on` internally.
     Reentry inside a host handler dispatched by a SyncRuntime call
     stays sync: the handler receives `&mut HostCallContext`,
     obtains a `ReentryCapability`, and blocks the same tokio
     runtime on the reentry future. No consumer-visible async.

3. **Ducklink migration** (~1-2 days):
   - Retire the TLS / unsafe / RAII scaffolding listed above.
   - Move `entry_connection` onto `CoreStoreState`; wire in `open`
     / `close`.
   - Rewrite `nested_exec` around `ctx.reentry()`.
   - Verify the fieldbook two-catalog bug tests still pass.

## Open questions

1. **Should the reentry capability carry the instance identity?**
   Ducklink's `primary_nested_exec` always calls back to the SAME
   instance that dispatched the host handler. Other workloads might
   want to call into a different instance (e.g. a scheduler that
   dispatches to whichever instance the ready-work queue picks).
   The proposed API commits to "same instance" — enough for
   ducklink, matches wasmtime's `Caller` semantics. A future
   `reentry_across_instances` primitive would be additive.

   **Workload cross-check** (2026-09-21): girder's
   `HostState::execute` was proposed as a candidate second
   workload for this primitive. Investigated at wasmos commit
   `fae8b5ad` — girder's actor model precludes host-callback
   reentry into the same instance. Actor turns are bounded guest
   executions; guest-side `call` operations go through the
   runtime's mailbox, not back into the same guest store during
   a callback. No `reentr` / `nested_exec` / equivalent pattern
   found in `girder-runtime` or `girder-wasmtime`.

   Ducklink's `primary_nested_exec` remains the sole workload
   driving Phase 6.22. Per ADR §7, one workload is enough for
   a primitive; the API is general and a future workload with
   the same pattern (host callback invoking nested guest export
   on the same instance) can adopt it without wasmos changes.

2. **Nesting depth guard.** Ducklink's `NESTED_EXEC_MAX_DEPTH`
   guards against runaway callback recursion. Should wasmos enforce
   a similar cap in the adapter (e.g. tracking depth on
   `HostCallCtxAdapter`)? Provisional answer: leave to consumer —
   the depth guard is a policy choice per workload, not a runtime
   safety property.

3. **Reentry from within a sync host handler dispatched by an
   `async` call_export.** The sync bridge already lifts a
   `SyncHostCall` into the `HostCall` async trait via
   `SyncHostCallAdapter`. If that sync body calls
   `ctx.reentry()?.call_export(...)`, it can't `.await` — it must
   `block_on`. The adapter can provide a
   `ReentryCapability::call_export_blocking` sync sibling for this,
   or the `SyncRuntime`'s tokio handle can be threaded through and
   the sync body uses `SyncRuntime::block_on(reentry.call_export(...))`.
   Provisional: expose a `blocking_call_export` on
   `ReentryCapability` that internally uses the same runtime the
   `SyncHostCallAdapter` is running under. Concrete design pins to
   the runtime-handle plumbing already sketched in the SyncRuntime
   facade (`a98bc76b`).

## Status

**Design landed 2026-09-21. Implementation LANDED 2026-09-21.**

- ✅ `wasmos_runtime_api::ReentryCapability` + `ReentryCapabilityImpl`
  API shipped (wasmos commit `0097cdf2`).
- ✅ `HostCallContext::reentry()` returns
  `Err(CapabilityUnavailable)` when the adapter doesn't advertise
  the primitive. Two unit tests in the api crate lock the shape
  (`4ffbc7e3`).
- ✅ v48 adapter's `HostCallCtxAdapter::reentry_capability`
  returns a `WasmtimeReentryCapability` that reborrows via
  `StoreContextMut::as_context_mut()` and retains the current
  instance handle. `Runtime::instantiate` stashes the instance on
  `AdapterHostState.current_instance` after
  `linker.instantiate_async`.
- ✅ `resolve_export` and `invoke_func` broadened to
  `impl AsContextMut<Data = AdapterHostState>` so they accept the
  StoreContextMut reborrow.
- ✅ **Config-gated capability shipped.** `RuntimeConfig::allow_host_callback_reentry`
  toggles the wasmtime engine between the streams/futures/threading
  configuration (default) and the reentry-capable configuration.
  `WASMOS_HOST_CALLBACK_REENTRY` advertised iff the config is on.
  Two integration tests lock both paths — reentry works under
  the opt-in config; traps with `CannotEnterComponent` under the
  default.

### Constraint discovered during v48 implementation

wasmtime 48's async component model tracks which top-level
component instance is currently entered on each guest task
(via `Store::may_enter`). Attempting a nested `call_export` from
a host handler traps with `CannotEnterComponent`. The constraint
fires whenever `concurrency_support` is enabled, which is
required by wasmos's default `wasm_component_model_async(true)`
config.

The `WasmtimeReentryCapability` plumbing IS correct — it resolves
the export and dispatches the call — but wasmtime's own reentry
gate rejects the nested entry.

**Why ducklink's `primary_nested_exec` works today**: ducklink runs
in sync-only wasmtime WITHOUT `wasm_component_model_async(true)`.
Under that config, wasmtime uses the `concurrent_disabled` shim
where `may_enter` unconditionally returns `Ok(true)` and reentry
is permitted. This is the pattern ducklink's
`reentrancy_poc.rs::wall2_wasmtime_permits_reentry_from_host_callback_with_caller`
locks.

**Implication for the design**: the API surface is correct and
adapter-agnostic (a hypothetical wasmtime edge-adapter or wamr
adapter that supports reentry can advertise the capability), but
the LTS wasmtime 48 adapter under wasmos's default async config
cannot support it. The capability is deliberately **not**
advertised — advertising it would be a lie under ADR §12.

### Follow-up

The trade-off the config knob makes is now explicit. Under
`allow_host_callback_reentry = true`, the wasmos v48 adapter:

- Configures wasmtime with `wasm_component_model_async(false)` +
  `concurrency_support(false)` +
  `wasm_component_model_error_context(false)` (the whole
  `requires_concurrency` feature set).
- Disables `wasm_threads(true)` + `shared_memory(true)`.
- Advertises `WASMOS_HOST_CALLBACK_REENTRY` but drops
  `WASM_THREADS`, `WASMOS_SHARED_MEMORY`, and
  `WASMOS_SHARED_MEMORY_IMPORTS` from `default_capabilities`.

Ducklink's `primary_nested_exec` opts into this config. Workloads
that need streams / futures / component-model threading / shared
memory leave the flag off.

Nothing outside wasmos changes until ducklink's migration lands
against this config. The recipe tracks the ducklink-side follow-up.
A future investigation into wasmtime's concurrent-mode reentry
primitives (if any exist) could offer a path that doesn't trade
concurrency features away — deferred until a workload actually
requires the combination.
