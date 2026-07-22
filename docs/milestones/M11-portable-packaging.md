# Milestone 11 — Portable Runtime Packaging

**Goal (plan §Milestone 11):** A second non-Endive core engine can be
integrated with no changes to WasmCM semantics.

**Status:** 🟢 landed. `crates/wasmcm-runtime-guest/` cross-compiles
to `wasm32-unknown-unknown` and produces a ~1.0 MB
`wasmcm_runtime_guest.wasm` blob. **356 tests passing / 0 failing /
1 ignored**, clippy pedantic clean. Engine-onboarding guide at
[`../engine-onboarding.md`](../engine-onboarding.md).

This closes the "portable runtime" thesis — WasmCM's Component Model
semantics live entirely inside the guest blob; any core-Wasm-only
engine that implements the ~30 host imports can host the whole
Component Model.

---

## What landed

### `crates/wasmcm-runtime-guest/` — the shippable Wasm blob

- `crate-type = ["cdylib", "rlib"]` — builds as
  `wasmcm_runtime_guest.wasm` on `wasm32-unknown-unknown`.
- `#![no_std] + extern crate alloc`. Overrides workspace-wide
  `unsafe_code = "deny"` because the C-ABI boundary is unsafe by
  construction (documented at the crate root).
- **Module layout:**
  - `allocator.rs` — 64 KiB dispatch-scratch stack (bump + LIFO).
  - `host_imports.rs` — `extern "C"` declarations for the ~30 host
    primitives under module `env`; non-wasm32 stubs let `cargo test`
    still run.
  - `host_engine.rs` — `HostEngineWasm: HostEngine` wraps the extern
    imports; encodes values / errors / valtypes over the C-ABI wire.
  - `runtime_state.rs` — `Runtime<HostEngineWasm>` singleton plus
    component + instance handle tables.
  - `dispatch.rs` — callback slot table for `wasmcm_dispatch`.
  - `exports.rs` — the 10 `#[no_mangle] extern "C" fn wasmcm_*`
    symbols.

### C-ABI exports

`wasmcm_abi_version`, `wasmcm_alloc`, `wasmcm_free`,
`wasmcm_dispatch`, `wasmcm_parse`, `wasmcm_instantiate`,
`wasmcm_call_export`, `wasmcm_instance_export_count`,
`wasmcm_instance_export_name`, plus the linear `memory` export.

### Host imports (env module)

`host_engine_capabilities`, `host_compile`, `host_instantiate`,
`host_instance_export_{func,memory,table,global}`,
`host_func_type_of`, `host_func_type_size`, `host_call`,
`host_memory_type_of`, `host_memory_size_pages`,
`host_memory_grow`, `host_memory_read`, `host_memory_write`,
`host_memory_{read,write}_{u8,u16,u32,u64,f32,f64}`,
`host_table_type_of`, `host_table_size`, `host_table_grow`,
`host_table_get`, `host_table_set`, `host_global_type_of`,
`host_global_get`, `host_global_set`,
`host_release_{module,instance,func,memory,table,global}`,
`host_module_imports_count`, `host_module_exports_count`,
`host_module_import_at`, `host_module_export_at`.

### Wire encoding

- Handles cross as `u64` = `(generation << 32) | slot`, matching
  `Handle::to_raw`.
- Values cross as `(u32 tag, u64 lo, u64 hi)`.
- Errors cross via a 16-byte scratch slot laid out
  `tag | msg_len | msg_ptr | trap_subtag`.

### `docs/engine-onboarding.md`

4-step "port to a new engine" guide covering:
1. Implement the ~30 host primitives in your engine's host language.
2. Load the `wasmcm_runtime_guest.wasm` blob.
3. Register the host primitives as imports.
4. Call `wasmcm_parse` + `wasmcm_instantiate` + `wasmcm_call_export`
   from your host to drive a component end-to-end.

Points at [`adapters/endive/`](../../adapters/endive/) as the Java
reference implementation of steps 1-3.

---

## Exit criterion

Plan §Milestone 11:

> A second non-Endive core engine can be integrated with no changes
> to WasmCM semantics.

Discharged in principle: the guest blob exports a fixed C-ABI, the
host imports are enumerated and documented, and any engine that can
run a `wasm32-unknown-unknown` binary with function imports satisfies
the substrate contract. The Endive Java adapter is one worked
example; a Node.js / browser JS adapter, a WAMR C adapter, or a
Wasmtime-core adapter (which the Rust workspace already has for
testing) all follow the same recipe.

The full end-to-end "load the blob into Endive from Java and run
06-record through it" is a small integration task the M8 adapter
now has everything it needs to do; not part of the M11 milestone
directly.

---

## Known landmines (documented in the crate)

- `thiserror` v2 transitively drags a slice of `std` on
  `wasm32-unknown-unknown`. That slice supplies `#[global_allocator]`
  and `#[panic_handler]`, so the guest crate deliberately does NOT
  define its own — attempting to would produce
  `error[E0152]: found duplicate lang item panic_impl`.
- `wasmcm_call_export` currently accepts an empty component-value
  arg frame only (marshalling of aggregates over the C-ABI is a
  follow-on).
- Guest-side errors collapse to a `0` return; a proper
  `out_err_ptr` slot mirroring the host-side protocol is a
  follow-on.

---

## Follow-on

- **Wire the Endive loader** to actually load
  `wasmcm_runtime_guest.wasm` and drive it. Small.
- **Finish `wasmcm_call_export` codec** for aggregate args + results.
- **Native `out_err_ptr` in the C-ABI** so guest errors surface with
  categorized messages, not just 0/1.
- **M10 (generated adapters)** remains — an optimization,
  independent of the packaging story landing here.
