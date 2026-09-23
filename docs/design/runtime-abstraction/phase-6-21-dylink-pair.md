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
    `CapabilityUnavailable(wasmos:memory-view)`.** The borrow-
    scoped `MemoryView` can't carry the async mutex guard
    through the sync trait signature. Consumers use the async
    `read_memory` / `write_memory` methods, which lock the
    mutex internally.

The impl also enforces two hard resource ceilings on the
planned shared layout so a corrupted `dylink.0` payload can't
allocate unbounded memory or table entries:

  * `MAX_SHARED_MEMORY_PAGES` = 4096 (256 MiB).
  * `MAX_SHARED_TABLE_ENTRIES` = 65 536.

Both ceilings are documented in `dylink_pair.rs`; a
legitimate wasi-sdk PIC pair lands well below both.

## Follow-ons landed (2026-09-17)

Three of the four v48-adapter follow-ons from BACKLOG.md
landed as one pass:

### `resolve_gots` — full GOT.func / GOT.mem pass

Every wasi-sdk PIC module emits an import for each cross-
module function pointer as `GOT.func.<name>` (a mutable i32
holding the shared-table slot the funcref lives at) and each
cross-module data symbol as `GOT.mem.<name>` (a mutable i32
holding the shared-memory offset). Before this landing, both
kinds of imports were caught by the linker's
`define_unknown_imports_as_traps` sweep — the guest could
instantiate, but any indirect call through a GOT.func slot
would trap on a null funcref.

`instantiate_pic_side` now walks each module's imports for
`GOT.func.*` / `GOT.mem.*` (both must be typed as mutable i32
globals) and creates a fresh placeholder global with initial
value 0 for each. The per-side `GotBindings` map is threaded
back up to `instantiate_dylink_pair_impl`. After both sides
instantiate but BEFORE `_initialize` / `__wasm_call_ctors`
fires, `resolve_gots` walks each side's bindings:

  * For each `GOT.func.<name>`, look up `<name>` as a
    function export on peer (first) or guest (second). On
    hit, grow the shared table by 1 with the funcref and
    write the new slot index into the placeholder global.
  * For each `GOT.mem.<name>`, look up `<name>` as an
    exported i32 global on either side (wasi-sdk emits data-
    symbol addresses that way) and copy the exporter's
    current value into the placeholder global.

A symbol with no exporter is left at zero — the guest still
traps if it dereferences it, but the trap fires from actual
guest code rather than link setup. Two smoke tests
(`resolve_gots_wires_got_func_to_peer_export`,
`resolve_gots_wires_got_mem_to_peer_exported_global`) exercise
both resolution kinds against a hand-crafted PIC pair.

### Host-side JIT-install removed (see security-posture.md Finding #2)

The sibling `WasmtimeModuleInstance::compile_module_and_install_into_table`
was removed on 2026-09-17 — no consumer wired it, and any
shared-store variant would have been speculative. The
callback-scope variant on `CoreImportContext` covers the
guest-initiated JIT-install pattern and stays. If a
consumer ever surfaces the host-side / drain-loop shape,
this section can be revisited alongside re-adding the parent
primitive.

### Strict host-import registration opt-in

Closes the long-standing
`TODO(phase-3, workload=strict-registration)` on v48 + edge
`host_imports.rs` by making it a per-instance flag on
`ExecutionContext` rather than a global policy. Default
remains permissive (a shared `HostImports` set can be reused
across components without breaking). Opt in with
`ExecutionContext::with_strict_host_registration(true)`; the
adapter then errors at instantiate time with
`RuntimeError::MissingImport` naming the first registered
interface that the component doesn't import.

Two tests
(`unused_host_registration_is_silently_ignored_by_default`
and `strict_host_registration_rejects_unused_interface`) pin
both branches.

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
