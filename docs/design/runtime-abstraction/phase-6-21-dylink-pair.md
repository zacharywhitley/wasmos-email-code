# Phase 6.21 — `instantiate_dylink_pair` compound primitive

**Date opened**: 2026-09-16
**Workload**: fiji-jit-broker's dylink loader
(`jit_guest_loader.rs`, 1247 LOC) — the migration lands
against this primitive instead of a stack of raw
Global/Table/multi-instantiate primitives that the
security-posture retraction removed.
**Status**: v48 adapter impl LANDED (2026-09-16). API surface
stub + design doc + capability declared as of that date; the
compound primitive now runs end-to-end against the v48 adapter
with 3 smoke tests exercising the golden path + two rejection
paths.

## Motivating workload

`crates/fiji-jit-broker/src/jit_guest_loader.rs` (fijivm)
loads two PIC modules paired against ONE shared wasmtime
`Store<T>`:

  * **libc peer** (`libc.so` from wasi-sdk) — provides
    libc, libdl, libsetjmp, and emulated-* symbols to the
    guest.
  * **fiji-jit-guest** — the JIT-emitter module, guest of
    the pair.

The pair shares:
  * one shared linear memory (both instances import
    `env.memory`),
  * one shared function table (both instances import
    `env.__indirect_function_table`),
  * five PIC dylink globals per instance
    (`__memory_base`, `__table_base`, `__stack_pointer`,
    per-symbol `GOT.func.*` placeholders that get resolved
    after instantiation).

After both instantiate, the loader walks each instance's
`dylink.0` element segments and installs cross-references:
the peer's exported functions become entries in the shared
table so the guest can `call_indirect` them.

The retracted primitives (6.19 funcref-forward, 6.20
multi_instantiate, proposed 6.21 post-instantiate global
mutation, proposed 6.22 returned-globals) all leaked
either opaque handles across store borrows or cross-
instance state manipulation. Per `security-posture.md`
that model is unacceptable — capability enforcement moves
out of the type system.

## What lands

ONE compound primitive that the adapter runs internally
end-to-end under its own `&mut Store` borrow. Consumers
supply the compiled modules + per-instance execution
contexts; the adapter parses the dylink metadata, allocates
the shared store + shared memory + shared table, wires
cross-imports, instantiates both, and runs the funcref-
forwarding pass. Consumers get back two opaque
`ModuleInstance`s that ARE dylink-linked but CANNOT punch
holes between them post-instantiate.

```rust
/// Phase 6.21 — instantiate a wasi-sdk dylink module pair
/// (peer + guest) against a single shared adapter-internal
/// store, with shared memory + shared function table + full
/// resolve_gots pass — all under the adapter's own `&mut
/// Store` borrow.
///
/// See `docs/design/runtime-abstraction/phase-6-21-dylink-pair.md`
/// for the design rationale (compound primitive over raw
/// per-operation primitives).
async fn instantiate_dylink_pair(
    &self,
    _peer_module: &CompiledModule,
    _peer_context: ExecutionContext,
    _guest_module: &CompiledModule,
    _guest_context: ExecutionContext,
) -> RuntimeResult<(ModuleInstance, ModuleInstance)> {
    Err(RuntimeError::CapabilityUnavailable(CapabilityError::new(
        crate::capability::well_known::WASMOS_DYLINK_PAIR,
        self.metadata().capabilities.iter().cloned().collect(),
    )))
}
```

Capability: `wasmos:dylink-pair`.

## Security posture

Per `security-posture.md` rubric:

  1. **`&mut Store` location**: adapter-internal only. The
     adapter creates the shared store, does the entire
     dylink dance, and returns two opaque instances. The
     store is never returned to the consumer; the consumer
     never holds it directly.
  2. **Opaque handles outliving store borrows**: no. The
     two returned `ModuleInstance`s each carry an owned
     backing that the adapter defines — they can be
     `Drop`ped independently. The shared store lives as
     long as either instance lives (adapter enforces via
     Arc + drop ordering).
  3. **Cross-instance state manipulation**: no direct
     access. Any state sharing (memory, table entries) was
     wired at instantiation time via imports — the same
     shape wasmos already allows via
     `ExecutionContext.core_global_imports` and
     `shared_memory_imports`. After instantiation, the two
     instances are as isolated as any other wasmos
     `ModuleInstance` pair.
  4. **Derives from a real workload**: yes — fiji-jit-
     broker's dylink loader is the ONE concrete consumer
     that motivates this primitive.
  5. **Compound over raw**: yes — this is the whole
     point. Compound keeps capability enforcement inside
     the adapter.

The primitive is JIT-adjacent but not JVM-specific.
Dylink is a wasm/wasi-sdk PIC feature; any wasi-sdk PIC
consumer (not just fiji) would use this. Satisfies
ADR-0029 §7 (per-workload derivation, no JVM-specific
verbs).

## What the adapter does internally

Sketch — wasmtime v48:

```rust
async fn instantiate_dylink_pair(
    &self,
    peer_module: &CompiledModule,
    mut peer_context: ExecutionContext,
    guest_module: &CompiledModule,
    mut guest_context: ExecutionContext,
) -> RuntimeResult<(ModuleInstance, ModuleInstance)> {
    // Downcast to concrete wasmtime modules.
    let peer = extract_wt_module(peer_module)?;
    let guest = extract_wt_module(guest_module)?;

    // Parse dylink.0 metadata from both module bytes.
    // (Adapter-internal; consumer never sees the raw wasm.)
    let peer_dylink = parse_dylink_mem_info(&peer.bytes)?;
    let guest_dylink = parse_dylink_mem_info(&guest.bytes)?;

    // Plan the shared layout: memory size = max of both
    // dylink mem regions + stack; table size = max of both
    // dylink table regions.
    let layout = SharedLayout::plan(peer_dylink, guest_dylink);

    // Create the shared store + shared memory + shared
    // table. All inside the adapter's own borrow.
    let mut store = wasmtime::Store::new(&self.engine, ());
    let shared_mem = wasmtime::SharedMemory::new(
        &self.engine,
        MemoryType::shared(layout.mem_pages, layout.mem_pages),
    )?;
    let shared_table = wasmtime::Table::new(
        &mut store,
        TableType::new(RefType::FUNCREF, layout.table_size, None),
        Ref::Func(None),
    )?;

    // Instantiate the peer with shared mem + table + PIC
    // globals wired as imports. peer_context.core_global_imports
    // + shared_memory_imports feed the wiring.
    let peer_instance = install_into_shared_store(
        &mut store, peer, &peer_context, &shared_mem, &shared_table,
    )?;

    // Instantiate the guest — same shape, plus the guest's
    // imports that come from the peer's exports (auto-
    // discovered from dylink.0 metadata, not from consumer-
    // supplied cross-imports).
    let guest_instance = install_into_shared_store_with_peer_exports(
        &mut store, guest, &guest_context, &shared_mem, &shared_table,
        &peer_instance,
    )?;

    // resolve_gots — walk element segments, install funcrefs
    // into shared_table. All inside the adapter's borrow.
    resolve_gots(&mut store, &shared_table,
                 &peer_instance, &peer_dylink,
                 &guest_instance, &guest_dylink)?;

    // Wrap both wasmtime instances into wasmos opaque
    // handles that share ownership of the store.
    let store_arc = Arc::new(TokioMutex::new(store));
    Ok((
        wrap_shared_instance(peer_instance, Arc::clone(&store_arc), peer_context),
        wrap_shared_instance(guest_instance, store_arc, guest_context),
    ))
}
```

### Shared-store ownership shape

The subtle design question: `WasmtimeModuleInstance` today
owns a `Store<()>` directly. Two dylink-paired instances
CANNOT each own the store — they must share it. Two options:

  * **A (recommended)**: introduce a new
    `WasmtimeSharedStoreInstance` variant that holds
    `Arc<TokioMutex<Store<()>>>` + its own
    `wasmtime::Instance`. All `ModuleInstanceImpl` methods
    take the mutex lock before operating. Slower (async
    mutex acquisition per call) but ownership is clean.
  * **B**: dylink pair returns a compound wrapper type
    holding both instances + one store; individual
    `ModuleInstance`s inside are proxies. More API
    surface.

Recommendation A. The mutex-per-call cost is negligible on
the JIT-install path (which is not hot), and it keeps the
`ModuleInstance` surface unchanged.

## What this does NOT cover

Explicitly out of scope, per security-posture:

  * Runtime addition of new dylink dependencies AFTER the
    pair is instantiated. Compound primitive returns a
    frozen pair; if the workload changes, restart.
  * Cross-instance funcref forwarding as a general
    primitive. Inside the dylink pair, the adapter
    resolves funcrefs; consumers cannot request additional
    forwarding after the fact.
  * Post-instantiate mutation of the shared globals
    (`__stack_pointer` grows during execution, but that's
    guest-side, not host-driven).

If a future workload needs these, they land as their own
compound primitives.

## Sequencing

  1. **LANDED** — API stub + capability + this design doc.
  2. **LANDED (2026-09-16)** — v48 impl. Ships as
     `runtime/wasmtime/v48/src/dylink.rs` (dylink.0 parser,
     12 unit tests) + `runtime/wasmtime/v48/src/dylink_pair.rs`
     (SharedLayout planner + `WasmtimeSharedStoreInstance`, 9
     unit tests) + the `instantiate_dylink_pair_impl` free fn
     in `runtime/wasmtime/v48/src/runtime.rs`, all guarded by
     `runtime/wasmtime/v48/tests/dylink_pair_smoke.rs` (3
     integration tests: golden-path shared-memory round-trip,
     `core_imports` rejection, non-PIC-module rejection). The
     impl passes all 5 security-posture rubric points; see
     `security-posture.md` and the audit doctrine.
  3. **Fiji-side** (next): `load_fiji_jit_guest_with_wasmos`
    (audit Slice A, already landed) becomes a thin caller
    of `runtime.instantiate_dylink_pair(...)`. Retires
    ~1000 LOC of jit_guest_loader.rs internals.

## Landed impl notes (2026-09-16)

The v48 impl diverges from the design's Option-A sketch on two
small points; both are conservative security choices, not
design changes:

  * **`context.core_imports` (async host callbacks) rejected
    up-front.** Async callbacks re-entering the shared store
    would deadlock the `tokio::sync::Mutex` guarding the
    `Arc<Mutex<Store<()>>>` handle. Descriptor-based imports
    (`core_global_imports`, `core_table_imports`,
    `shared_memory_imports`) work as expected because they
    resolve at instantiate time. A future slice can grow a
    re-entrancy-safe callback path if a workload asks.
  * **`memory_view` on shared-store instances returns
    `CapabilityUnavailable`.** The borrow-scoped `MemoryView`
    can't carry the async mutex guard through the sync trait
    signature. Consumers use the async `read_memory` /
    `write_memory` methods, which lock the mutex internally.

The impl also enforces two hard resource ceilings on the
planned shared layout so a corrupted `dylink.0` payload can't
allocate unbounded memory or table entries:

  * `MAX_SHARED_MEMORY_PAGES` = 4096 (256 MiB).
  * `MAX_SHARED_TABLE_ENTRIES` = 65 536.

Both ceilings are documented in `dylink_pair.rs`; a
legitimate wasi-sdk PIC pair lands well below both.

## Related

  * `security-posture.md` — the doctrine anchor.
  * `phase-6-13-guest-memory-view.md` — MemoryView (kept).
  * `phase-6-14-consumer-state-carrier.md` — consumer_state (kept).
  * `phase-6-16-global-primitive.md` — GlobalDescriptor
    (kept for Shape A imports).
  * `phase-6-17-table-primitive.md` — TableDescriptor
    (kept for Shape A imports).
  * fijivm `doctrine/forks/wasmos-migration-2026-09-15/fiji-jit-broker-loader-audit-2026-09-16.md` — the audit
    that specifies Fiji-side slice sequencing.
