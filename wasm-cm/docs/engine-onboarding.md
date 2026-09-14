# Engine Onboarding

How to bring up a new core-Wasm engine as a WasmCM host.

The path is:

1. Implement the `wasmcm:host/core-engine` primitives in your host
   language.
2. Load the shipped `wasmcm_runtime_guest.wasm` blob into a plain
   core-Wasm instance.
3. Register your primitives as the `env::host_*` imports on that
   instance.
4. Drive components by calling `wasmcm_parse` +
   `wasmcm_instantiate` + `wasmcm_call_export` from the host.

The Java Endive adapter under
[`adapters/endive/`](../adapters/endive/) is the reference
implementation.

## Prerequisites

- The engine can load a core-Wasm module (MVP + reference-types is
  enough for M11).
- The engine can register host-provided imports keyed by
  `(module_name, item_name)`.
- The engine exposes a memory-view API — the ability to read and
  write bytes into the guest instance's linear memory at arbitrary
  offsets.
- The engine surfaces traps as a distinct condition the host code
  can catch (not `SIGSEGV`).

## Step 1 — Implement the host primitives

Every function below must be registered under the `env` module. The
guest imports them by these exact names.

See the Rust source of truth at
[`crates/wasmcm-runtime-guest/src/host_imports.rs`](../crates/wasmcm-runtime-guest/src/host_imports.rs)
for signatures.

### Handle encoding

Every host-side object is a `u64` handle laid out as
`(generation << 32) | slot`. `0` is reserved for null / missing. The
host is responsible for maintaining a generation-checked table (like
[`wasmcm_host_api::HandleTable`](../crates/wasmcm-host-api/src/handle.rs))
and rejecting stale handles with `Error::InvalidHandle`.

The Endive Java adapter's `Handle` / `HandleTable` are the reference
implementation.

### Value encoding

Every core-Wasm `Value` crosses the ABI as a `(u32 tag, u64 lo, u64 hi)`
triple:

| tag | Rust arm | `lo` | `hi` |
|---:|---|---|---|
| 0 | `Value::I32(i32)` | value bits zero-extended | 0 |
| 1 | `Value::I64(i64)` | value bits | 0 |
| 2 | `Value::F32(f32)` | `to_bits()` zero-extended | 0 |
| 3 | `Value::F64(f64)` | `to_bits()` | 0 |
| 4 | `Value::V128(u128)` | low 64 | high 64 |
| 5 | `Value::FuncRef(Option<Handle>)` | `handle.to_raw()`; 0 = null | 0 |
| 6 | `Value::ExternRef(Option<u64>)` | slot id; 0 = null | 0 |

### Error / trap encoding

Every fallible primitive takes an `out_err_ptr: u32` pointing at a
16-byte slot laid out as:

```
offset  size  meaning
     0     4  u32 tag (0 = OK, 1..=9 = Error variant, see below)
     4     4  u32 msg_len (bytes)
     8     4  u32 msg_ptr (guest-memory offset; UTF-8; 0 if no msg)
    12     4  u32 trap_subtag (only if tag == 6 / TRAP)
```

Tag values (constants live in `host_imports.rs`):

| tag | meaning |
|---:|---|
| 0 | Success |
| 1 | `Error::Malformed(msg)` |
| 2 | `Error::Invalid(msg)` |
| 3 | `Error::Unlinkable(msg)` |
| 4 | `Error::Uninstantiable(msg)` |
| 5 | `Error::Compile(msg)` |
| 6 | `Error::Trap(...)` — see `trap_subtag` |
| 7 | `Error::UnsupportedFeature(msg)` |
| 8 | `Error::InvalidHandle` (no msg) |
| 9 | `Error::Io(msg)` |

Trap subtag: `0`=Unreachable, `1`=MemoryOutOfBounds,
`2`=TableOutOfBounds, `3`=IndirectCallTypeMismatch,
`4`=IntegerDivideByZero, `5`=IntegerOverflow,
`6`=InvalidConversionToInteger, `7`=NullReference, `8`=CastFailure,
`9`=StackOverflow, `10`=Interrupted, `11`=Other (with `msg`).

The host allocates the message bytes wherever it likes so long as
`msg_ptr` addresses valid guest memory the guest can read for the
duration of the primitive's return. Usually the host allocates the
message through `wasmcm_alloc` before returning and lets the guest
free it after decoding.

### The primitives

Grouped by resource kind. `(u32, u32)` triples in the "returns"
column mean the primary word plus one or more `out_ptr` scratch slots
written by the host.

#### Capabilities

- `host_engine_capabilities() -> u64` — return an 11-bit-packed
  capability bitmask matching
  [`EngineCapabilities`](../crates/wasmcm-host-api/src/capabilities.rs):
  bit 0 = `multi_value`, bit 1 = `reference_types`, ..., bit 10 =
  `tail_call`.

#### Modules

- `host_compile(bytes_ptr: u32, bytes_len: u32, out_err: u32) -> u64`
- `host_release_module(module_handle: u64, out_err: u32) -> u32`
- `host_module_imports_count(module_handle: u64) -> u32`
- `host_module_exports_count(module_handle: u64) -> u32`
- `host_module_import_at(module_handle: u64, index: u32, out_ptr: u32, out_cap: u32) -> u32`
- `host_module_export_at(module_handle: u64, index: u32, out_ptr: u32, out_cap: u32) -> u32`

The introspection primitives are not consulted by the M11 runtime
(it uses the parsed IR); a host may return zero counts to defer
implementation.

#### Instances

- `host_instantiate(module_handle: u64, imports_frame_ptr: u32, imports_frame_len: u32, out_err: u32) -> u64`
- `host_release_instance(instance_handle: u64, out_err: u32) -> u32`
- `host_instance_export_func(instance_handle: u64, name_ptr: u32, name_len: u32, out_err: u32) -> u64`
- `host_instance_export_memory(instance_handle: u64, name_ptr: u32, name_len: u32, out_err: u32) -> u64`
- `host_instance_export_table(instance_handle: u64, name_ptr: u32, name_len: u32, out_err: u32) -> u64`
- `host_instance_export_global(instance_handle: u64, name_ptr: u32, name_len: u32, out_err: u32) -> u64`

An imports frame is not exercised by the M11 slice (`imports_len ==
0`); parking the encoding until real callsites arrive.

#### Functions

- `host_func_type_size(func_handle: u64) -> u32` — bytes needed for
  the encoded func-type.
- `host_func_type_of(func_handle: u64, out_ptr: u32, out_cap: u32) -> u32`
  — write into `out_ptr`:
  `u32 params_len | u32 results_len | u8[params_len] | u8[results_len]`
  where each `u8` is a `ValType` tag (see the table above).
- `host_call(func_handle: u64, args_ptr: u32, args_len: u32, out_result_ptr: u32, out_result_len: u32, out_err: u32) -> u32`
  — the args frame is `u32 count | { u32 tag, u32 pad, u64 lo, u64 hi } * count`.
  On return, the host writes the two u32 result-slot fields
  (`*out_result_ptr = result_frame_ptr` and
  `*out_result_len = result_frame_len`). The result frame has the
  same layout as the args frame.
- `host_release_func(func_handle: u64, out_err: u32) -> u32`

#### Memory

Bulk and typed accessors — see
[`host_imports.rs`](../crates/wasmcm-runtime-guest/src/host_imports.rs)
for the exact set (`host_memory_read`, `host_memory_write`, plus
`host_memory_read_u{8,16,32,64}` / `_f{32,64}` and their write
counterparts).

- `host_memory_type_of(memory_handle: u64, out_ptr: u32)` writes:
  `u64 min_pages | u64 max_pages | u8 has_max | u8 shared | u8 is64 | 5 pad`.

#### Tables / Globals

Symmetric to memory. See
[`host_imports.rs`](../crates/wasmcm-runtime-guest/src/host_imports.rs)
for signatures.

## Step 2 — Load the guest blob

Build the blob:

```sh
cargo build -p wasmcm-runtime-guest --target wasm32-unknown-unknown --release
```

Then load
`target/wasm32-unknown-unknown/release/wasmcm_runtime_guest.wasm`
into a fresh instance in your engine, registering the `host_*`
imports from Step 1.

The Endive Java adapter reference:
[`adapters/endive/README.md`](../adapters/endive/README.md).

## Step 3 — Drive a component

From the host, call the guest exports:

1. `wasmcm_abi_version()` — assert it returns `1` before proceeding.
2. Copy the component bytes into guest memory:
   - `let ptr = wasmcm_alloc(len, 1)` on the guest side.
   - `hostMemoryWrite(ptr, componentBytes)` from the host side.
3. `let component_handle = wasmcm_parse(ptr, len)` — check non-zero.
4. `wasmcm_free(ptr, len)` to release the bytes.
5. `let instance_handle = wasmcm_instantiate(component_handle)`.
6. Introspect exports:
   `let n = wasmcm_instance_export_count(instance_handle)` and loop
   `wasmcm_instance_export_name(instance_handle, i, out_ptr, out_cap)`.
7. Call one: `wasmcm_call_export(instance_handle, name_ptr,
   name_len, 0)` — M11 requires an empty arg frame (`0`).

## Step 4 — Reference: Endive

The Java Endive adapter under [`adapters/endive/`](../adapters/endive/)
implements all of the above on top of Endive's public embedding API,
with no Endive source modifications.

See:
- [`adapters/endive/src/main/java/run/tegmentum/wasmcm/endive/HostEngine.java`](../adapters/endive/src/main/java/run/tegmentum/wasmcm/endive/HostEngine.java)
  — the Java `HostEngine` interface mirroring the Rust trait.
- [`adapters/endive/src/main/java/run/tegmentum/wasmcm/endive/WasmcmEndiveAdapter.java`](../adapters/endive/src/main/java/run/tegmentum/wasmcm/endive/WasmcmEndiveAdapter.java)
  — the concrete `HostEngine` on top of Endive.
- [`adapters/endive/src/main/java/run/tegmentum/wasmcm/endive/CanonicalDispatcherFrame.java`](../adapters/endive/src/main/java/run/tegmentum/wasmcm/endive/CanonicalDispatcherFrame.java)
  — the v1 wire-format helpers.

The follow-on "Java loader that boots
`wasmcm_runtime_guest.wasm`" reads the exports table produced above,
wires the Java `HostEngine` methods into the `env::host_*` slots,
then drives a component. That's the closing piece of the M8 exit
criterion.
