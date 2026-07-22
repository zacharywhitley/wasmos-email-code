All checks pass: workspace `cargo check` clean, clippy pedantic clean, all 53 tests green (39 preexisting + 14 new).

---

**Design choices**

- **Trait shape.** Single `HostEngine` trait with ~38 methods, dyn-object-safe (`&self`, no generics, no `impl Trait`). Adapters implement the whole surface as one unit; runtime code uses `&dyn HostEngine`. Sub-traits would fragment the impl and force downstream `dyn` bounds to be combined; per-resource impl blocks would need adapter-specific associated types and lose the WIT's 1:1 shape. Grouped in-file by resource kind matching the WIT.
- **Handles.** Kind-parameterised `Handle<K: HandleKind>` (32-bit slot + 32-bit generation, encoded to `u64` for wire use). Six zero-sized marker enums (`ModuleKind`…`GlobalKind`) give compile-time kind safety with no runtime cost. Manual `Copy`/`Clone`/`Hash`/`Debug` impls avoid the spurious `K: Trait` bounds that `#[derive]` would emit. `HandleTable<T, K>` provided as a slab helper — bumps the slot's generation on `remove` so freed handles can never alias a fresh insert at the same slot.
- **Error / TrapCode.** `thiserror`-derived enums matching the 9-arm `error` and 12-arm `trap-code` variants; `Trap(#[source] TrapCode)` chains the categorised trap through the `Display` output.
- **Value.** Enum with native `f32`/`f64`, `u128` for `V128`, `Option<FuncHandle>` for `funcref`, `Option<u64>` for `externref`. `PartialEq` compares floats by bit pattern so NaN payloads survive round-trip — matches dispatcher-frame v1 semantics.
- **Dispatcher.** Pure-arithmetic layout: per-type size/align constants, `align_up`, `frame_size`, `frame_align`, `offset_of`. Frozen at `DISPATCHER_FRAME_VERSION = 1`.
- **No wit-bindgen.** Hand-written; keeps the crate `no_std` with only `thiserror` as a dep.

**Files (all under `crates/wasmcm-host-api/`)**

- `Cargo.toml` — added `thiserror = { workspace = true }`
- `src/lib.rs` — module wiring, re-exports, `#![no_std] + extern crate alloc`, docs of the boundary rules
- `src/handle.rs` — `Handle<K>`, 6 kind tags, 6 type aliases, `HandleTable<T, K>`
- `src/value.rs` — `ValType`, `Value`, `FuncType`, `MemoryType`, `TableType`, `GlobalType`, `ExternalType`, `ImportKey`
- `src/error.rs` — `Error`, `TrapCode`
- `src/capabilities.rs` — `EngineCapabilities` with 11 fields + `none()`/`Default`
- `src/extern_import.rs` — `FuncBinding`, `ExternBinding`, `ExternImport`
- `src/dispatcher.rs` — v1 wire layout helpers
- `src/engine.rs` — the `HostEngine` trait

**Tests (14 total in `wasmcm-host-api`)**

Handle: stale-handle rejection after reinsert (same slot, new generation), out-of-range slot rejection, raw encoding round-trip. Value: v128 wire size = 16, discriminator reflection, NaN-bit-preserving PartialEq. Error: `TrapCode` and `Error` Display via thiserror, `Trap` chaining. Capabilities: default = all false. Dispatcher: `frame_size`/`frame_align` for every example in `docs/dispatcher-frame.md`, `offset_of` for `(i32 f64 i32)`, `align_up` power-of-two cases.

**Deferred**

- **`guest-dispatch` resource.** Deliberately not on `HostEngine`: it is per-adapter session state (dispatcher instance + export name), not a per-call primitive. Each adapter will expose its own `install_guest_dispatch(...)` on its concrete engine type; a small companion trait will be added to this crate once `wasmcm-runtime` has a real callsite (Milestone 3). A tracking comment sits at the bottom of `engine.rs`.
- **`Value::V128` lane semantics.** Stored as `u128` and treated as opaque 16 bytes per dispatcher-frame v1 §Layout.