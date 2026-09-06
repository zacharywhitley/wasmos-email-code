# wasmcm-runtime-guest

The WasmCM runtime packaged as a `wasm32-unknown-unknown` `cdylib`.

## Building

```sh
cargo build -p wasmcm-runtime-guest --target wasm32-unknown-unknown --release
```

Artifact:
`target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm`
(~1 MB unstripped, ~450 KB after `wasm-strip` / `wasm-opt`).

## Exports (dispatcher-frame v1 + M11 driver surface)

| Symbol | Purpose |
|---|---|
| `wasmcm_alloc(size: u32, align: u32) -> u32` | Allocate dispatch scratch; LIFO. |
| `wasmcm_free(ptr: u32, size: u32)` | Pop dispatch scratch; LIFO. |
| `wasmcm_dispatch(callback_id: u64, arg_ptr: u32) -> u32` | Invoke a registered guest callback. |
| `wasmcm_parse(bytes_ptr: u32, bytes_len: u32) -> u32` | Parse a component; returns a component-handle. |
| `wasmcm_instantiate(component_handle: u32) -> u32` | Instantiate; returns an instance-handle. |
| `wasmcm_call_export(instance_handle: u32, name_ptr: u32, name_len: u32, arg_frame_ptr: u32) -> u32` | Call an export by name; returns a result-frame pointer. |
| `wasmcm_instance_export_count(instance_handle: u32) -> u32` | Number of bound exports. |
| `wasmcm_instance_export_name(instance_handle: u32, index: u32, out_ptr: u32, out_cap: u32) -> u32` | Copy an export's name. |
| `wasmcm_abi_version() -> u32` | ABI version this guest speaks (currently `1`). |
| `wasmcm_shutdown() -> u32` | Best-effort graceful teardown; drops all live instances, components, host-providers, and scratch registries. Idempotent. Returns `1` on full clear, `0` on a re-entrant partial clear. |

Plus `memory` (the wasm module's linear memory), which the host reads
and writes through its own memory-view API.

## Imports the host must supply

All under module `env`. Full ABI in
[`../../docs/engine-onboarding.md`](../../docs/engine-onboarding.md).

- `host_engine_capabilities`, `host_compile`, `host_instantiate`
- `host_instance_export_{func,memory,table,global}`
- `host_func_type_of`, `host_func_type_size`, `host_call`
- `host_memory_type_of`, `host_memory_size_pages`, `host_memory_grow`
- `host_memory_read` / `host_memory_write` (bulk) plus
  `host_memory_{read,write}_{u8,u16,u32,u64,f32,f64}` (typed)
- `host_table_*`, `host_global_*`
- `host_release_{module,instance,func,memory,table,global}`
- `host_module_imports_count`, `host_module_exports_count`,
  `host_module_import_at`, `host_module_export_at`

## Wire encoding

- **Handles.** All host-side objects are `u64` opaque handles laid
  out as `(generation << 32) | slot`. `0` = null. See
  [`wasmcm_host_api::handle`](../wasmcm-host-api/src/handle.rs).
- **Values.** Each `Value` crosses as `(u32 tag, u64 lo, u64 hi)` per
  the `HOST_VT_*` constants in
  [`src/host_imports.rs`](src/host_imports.rs).
- **Errors.** Every fallible primitive takes an `out_err_ptr` scratch
  slot laid out as `u32 tag | u32 msg_len | u32 msg_ptr | u32
  trap_subtag`.
- **Dispatch scratch.** `wasmcm_alloc` / `wasmcm_free` obey the LIFO
  invariant frozen in [`docs/dispatcher-frame.md`](../../docs/dispatcher-frame.md).

## Design notes

- **Value codec lives in `wasmcm-value-codec`.** The
  self-describing wire codec for `ComponentValue` argument / result
  frames was extracted to its own crate in 2026-09 so native
  embedders (adapter-wasmtime, compose-dynlink-adapter, other
  wasmos runtime guests) can lift/lower structured values through
  the wasmos:runtime `v-canonical` channel using the same wire
  format the runtime-guest consumes at export dispatch time. This
  crate still re-exports it at the old path (`wasmcm_runtime_guest::codec`)
  for source-compatibility. See
  [`../wasmcm-value-codec/README.md`](../wasmcm-value-codec/README.md).
- **No custom `#[panic_handler]` / `#[global_allocator]`.** The
  transitive `thiserror` dep drags in a slice of `std` which supplies
  both. Defining our own races the same lang items and fails to link
  (`error[E0152]`). The dispatch-scratch stack ([`allocator.rs`](src/allocator.rs))
  is separate from the global heap.
- **`unsafe_code = "allow"`.** Overriding the workspace-level deny is
  necessary — the whole point of this crate is to translate between
  the runtime's safe Rust API and the C ABI wire format, which is
  unsafe by construction. See [`Cargo.toml`](Cargo.toml).
- **`crate-type = ["cdylib", "rlib"]`.** The `rlib` variant lets host
  tests (`cargo test --workspace`) exercise the module logic through
  the [`HostEngineWasm`](src/host_engine.rs) unit tests without going
  through wasm32 at all.

## Follow-ons

- The wasm blob is ~1 MB in debug and ~500 KB after `wasm-strip` +
  `wasm-opt -Oz`. A `#[global_allocator]` swap to a hand-rolled bump
  once `thiserror` is dropped will shave another ~200 KB.
- Error diagnostics from `wasmcm_parse` / `wasmcm_instantiate` /
  `wasmcm_call_export` currently collapse to `0`. A follow-on adds
  the same `out_err_ptr` slot pattern the host imports use, so the
  loader can display a real message.
