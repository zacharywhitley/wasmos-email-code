# Phase 6.2.i — Guest-export migration to wasmos abstraction (Option A)

**Started**: 2026-08-31
**Owner**: wasmos + ducklink coordination
**Status**: Design + primitive + first-callsite proof-of-concept (Session 1)

## The situation

Phase 6.2.h closed out at 27/27 extension SPI interface **host imports**
routed through the wasmos-native install path. Every host-import
dispatch (register-scalar, acquire-exclusive-lock, get-capability,
etc.) now flows through `SyncHostCall` handlers via the wasmos
resource-aware sync bridge. The wit-bindgen `Host*` trait impls in
`ducklink-runtime/src/extension.rs` remain as reference /
stateful-integration-test scaffolding but are no longer wired into the
wasmtime Linker at load time.

**The remaining direction: guest exports.**

Ducklink's `ExtensionInstance` still calls guest exports through
wit-bindgen-generated typed bindings:

```rust
bindings.duckdb_extension_guest().call_load(store.as_context_mut())?
bindings.duckdb_extension_callback_dispatch()
    .call_call_scalar_batch_col(&mut store, dispatcher_handle, &args, ctx)?
bindings.duckdb_extension_storage_write()
    .call_insert_rows(store.as_context_mut(), handle, txn, table, rows)?
```

**68 such callsites** across ducklink-runtime, each with distinct
typed args + return values that wit-bindgen generates typed dispatchers
for (`DuckdbExtension`, `DuckdbExtensionCallbackDispatch`,
`DuckdbExtensionStorageWrite`, etc.).

## What Option A means

Route every one of those 68 callsites through wasmos-runtime-api
value-marshalled dispatch instead of wit-bindgen typed dispatchers.
End state:

- Ducklink's `ExtensionInstance` holds no `bindings: DuckdbExtension`
  field. It holds the wasmtime `Instance` (or a wasmos `Instance`
  wrapper) + calls exports by string name with `Vec<Value>` args.
- The wit-bindgen macro-generated code (`DuckdbExtension`,
  `DuckdbExtensionCallbackDispatch`, …) can be deleted from
  `ducklink-runtime/src/lib.rs`'s ~14 `duckdb_extension_*_bindings`
  modules. That drops a large maintenance surface: today every
  additive `duckdb:extension@5.x` bump requires re-generating the
  bindings; after migration, additive bumps are pure WIT changes with
  no Rust generation.
- Migration to a non-wasmtime runtime (WAMR, browser) becomes
  possible for ducklink — currently blocked by the wit-bindgen
  dependency on `wasmtime::component::TypedFunc`.

## The three architectural options

### Option A.1 — Full value-marshalled dispatch

Every callsite constructs a `Vec<Value>` from its typed args, calls
`sync_export_bridge::call_export(store, instance, iface, method, args)`,
and lifts the returned `Vec<Value>` to the expected typed return.

**Pros**: retires wit-bindgen from ducklink entirely. Enables
non-wasmtime runtimes. Clean end state.

**Cons**: every callsite carries its own arg/return marshalling
code — significant per-callsite effort. Some callsites use complex
types (`Duckvalue`, `Colvec`, `Rowbatch`) that need mirror types on
the wasmos side; those mirror types already exist for the host-import
side (Phase 6.2.d.2's WitVariant derives) but the export-side wiring
needs a review to make sure they marshal cleanly through
`Vec<Value>`.

### Option A.2 — Keep typed dispatchers, route through wasmos plumbing

Ducklink keeps calling `bindings.xxx.call_yyy(...)` but the
underlying `TypedFunc` is fetched through wasmos abstraction, not
directly from the wasmtime instance. This is a smaller change but
doesn't retire wit-bindgen — the typed dispatchers still exist and
still couple to wasmtime types.

**Pros**: small, incremental.

**Cons**: half-migration. Wit-bindgen deps stay. Non-wasmtime runtime
migration still blocked. Not the ADR-0029 end state.

### Option A.3 — Progressive per-callsite migration (chosen)

Land the export bridge primitive + migrate callsites one at a time,
starting with the smallest (`call_load` — no args, `Result<(),
error>` return). Prove the pattern; migrate the rest in follow-up
sessions batched by shape.

**Pros**: risk-minimising, matches how Phase 6.2.h ran (session-per-
slice).

**Cons**: extended timeline — this arc is realistically many
sessions.

## Chosen path

**Option A.3** — start with the bridge primitive + `call_load`,
document the batches for follow-ups.

## Callsite inventory (68 total)

Grouped by wit-bindgen dispatcher module for future batch planning:

| Dispatcher                                          | Callsites |
|-----------------------------------------------------|-----------|
| `duckdb_extension_guest` (`call_load`, `call_shutdown`, `call_reconfigure`) | 3 |
| `duckdb_extension_callback_dispatch` (scalar/table/aggregate/pragma/cast) | 8 |
| `duckdb_extension_storage_write` (transaction, CRUD) | 10 |
| `duckdb_extension_copy_bindings` (copy_to/from) | 6 |
| `duckdb_extension_secret_bindings` (create_secret, etc.) | ~2 |
| `duckdb_extension_table_stream_bindings` (table-open, table-next, filtered) | ~4 |
| `duckdb_extension_conn_bindings` | ~2 |
| `duckdb_extension_aggregate_incr_bindings` | ~3 |
| `duckdb_extension_arrow_ext_bindings` (call_arrow_open/next/close) | ~3 |
| `duckdb_extension_parser_bindings` | ~2 |
| `duckdb_extension_optimizer_bindings` | ~2 |
| `duckdb_extension_index_bindings` / `duckdb_extension_index_write_bindings` | ~4 |
| `duckdb_extension_settings_bindings` | ~2 |
| `duckdb_extension_log_storage_bindings` | ~3 |
| Various other one-offs | ~14 |

**~68 sites total**, spread across ~14 wit-bindgen-generated modules.

## Session-1 execution plan

**Slice 6.2.i.1 — design brief** (this doc)

**Slice 6.2.i.2 — sync_export_bridge primitive**

Add `wasmos_runtime_wasmtime_v48::sync_export_bridge::call_export<S>(
  store, instance, iface, method, args) -> Vec<Value>` that:

- Looks up the export by qualified name
  (`iface + "#" + method`, or via `wasmtime::component::Instance::get_export`)
- Lifts args (`Vec<Value>` → `Vec<Val>`) using the sync-bridge-side
  lift/lower helpers, resource-aware to match the imports bridge
- Calls the wasmtime `Func` synchronously
- Lifts results (`Vec<Val>` → `Vec<Value>`) back

Reuses the resource-aware marshallers from
`sync_bridge_resource` — same discriminant lookup, same
`ResourceDynamic` construction. Consumer-facing signature is a
mirror of `install_host_call`.

**Slice 6.2.i.3 — migrate `call_load` in production loader**

`load_component_with_dynlink`'s

```rust
bindings.duckdb_extension_guest()
    .call_load(store.as_context_mut())?
    .map_err(|err| ...)?
```

becomes

```rust
let out = sync_export_bridge::call_export(
    store.as_context_mut(),
    &instance,
    "duckdb:extension/guest@5.0.0",
    "load",
    &[],
)?;
// call_load returns Result<(), string> — lift the Value::Result
if let Value::Result(Err(Some(payload))) = &out[0] { ... }
```

End-to-end verified via the Phase 6.2.h.8 `pintest_a` load test —
the load flow still succeeds after the swap.

Session 1 STOPS here. Sessions 2–N migrate the remaining 67
callsites in batches per dispatcher.

## Non-goals for Session 1

- Migrating the callback-dispatch, storage-write, copy, etc. batches.
- Removing the `DuckdbExtension` bindings field from
  `ExtensionInstance` (waits until every callsite migrates).
- Deleting the `duckdb_extension_*_bindings` modules in `lib.rs`
  (waits until the whole surface migrates).

## Fallback

Nothing about Phase 6.2.h's host-import migration depends on Phase
6.2.i landing. If Option A stalls, ducklink production continues to
work exactly as it does today — host imports through wasmos, guest
exports through wit-bindgen. That's the current stable state.
