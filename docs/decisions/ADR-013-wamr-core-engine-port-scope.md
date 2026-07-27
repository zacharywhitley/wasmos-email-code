# ADR-013 — WAMR Port of `wasmcm:host/core-engine`

- Status: **Superseded** by
  [ADR-014](ADR-014-provider-architecture.md) Blocker-3 (the wasmtime-shim
  CM-composition topology inside `hosts/wamr-cm/`). WAMR runs the portable
  CM impl over its own Core Wasm HAL — no nested wasmtime. Blockers-1 and
  Blockers-2 (SDK reflection gaps, dispatcher-pool import model) survive
  under the new architecture.
- Date: 2026-07-27
- Depends on: [ADR-002](ADR-002-core-engine-boundary.md),
  [ADR-004](ADR-004-adapter-emission-strategy.md),
  [ADR-008](ADR-008-runtime-guest-wit-canonical-export.md)
- Related:
  [`wit/core-engine.wit`](../../wit/core-engine.wit),
  [`hosts/rust-cm/`](../../hosts/rust-cm/),
  `/Users/zacharywhitley/git/wasmos/crates/host-wamr/` (existing Rust
  bindings to `wamr-rust-sdk`),
  `/Users/zacharywhitley/git/wamr-rust-sdk-fork/` (SDK source)

## Context

Per the `wasmcm-cm-host-family` design, WAMR is the third planned
backend for `wasmcm:host/core-engine@0.1.0`, targeting embedded / IoT
deployments where WAMR is the wasm engine of record.

Reference impl: `hosts/rust-cm/src/lib.rs` (wasmtime). WAMR sibling
does not yet exist anywhere in the `wasm-cm` workspace. Searches under
`/Users/zacharywhitley/git/`:

- No `hosts/wamr/` or `hosts/wamr-cm/` in `wasm-cm/`.
- No prior grep hits for `wamr|WAMR|wasm-micro|iwasm` in
  `wasm-cm/hosts/**`.
- **Existing infrastructure to reuse** (not to fork):
  - `wamr-rust-sdk-fork` — Rust bindings for WAMR's C API. Modules:
    `runtime`, `module`, `instance`, `function`, `value`,
    `host_function`, `wasi_context`. See `src/*.rs`.
  - `wasmos/crates/host-wamr/` (2238 LOC) — already wraps
    `wamr-rust-sdk` with a `HostState` + resource-table pattern for
    `host:wamr` primitives; provides `runtime_new`, `module_from_bytes`,
    `instance_new`, `instance_find_export`, `function_call`. Its
    `#[cfg(feature = "wamr")]` guard keeps the C sources optional.

## Home directory

New crate `wasm-cm/hosts/wamr-cm/`, sibling of `hosts/rust-cm/`. Same
`bindings::wasmcm::host::core_engine::Host` trait shape as `rust-cm`,
but the trait impl backs the resources with `wamr-rust-sdk` calls
instead of wasmtime calls.

Depend on `wamr-rust-sdk` behind an off-by-default `wamr` feature —
mirrors `wasmos/crates/host-wamr/Cargo.toml:8-19`. The default build
must compile without WAMR's C sources so downstream consumers can
select in.

**Do not** merge into `wasmos/crates/host-wamr/`. That crate satisfies
`wasmos:host/*` capability primitives (timers, http, websocket) for
`adapter-wamr.wasm`. This new crate satisfies `wasmcm:host/core-engine`
for `adapter-wasm-cm.wasm`. Different consumers, different lifetimes,
different WIT worlds. They can share dependency hooks — the
`GlobalRuntime` `OnceLock` singleton in `host-wamr/src/lib.rs:44–48`
is the canonical pattern for WAMR's process-wide runtime — but the
public trait surfaces are unrelated.

## Function-by-function mapping to `wamr-rust-sdk`

| WIT op | wamr-rust-sdk API | Notes |
|---|---|---|
| `query-engine-capabilities` | Static — WAMR feature set is build-time | `multi-value = true`, `bulk-memory = true`, `reference-types = true`, `simd`/`gc`/`memory64`/`tail-call` = false in the WAMR interpreter default; JIT expands the set. Report the interp minimum. |
| `compile` | `Module::from_vec(runtime, bytes, name)` | Sync — matches WIT. `wamr_rust_sdk::module::Module<'runtime>` needs a `&Runtime`; that runtime lives in the `OnceLock` per `host-wamr` precedent. Store the module by 'static lifetime laundering — sound because the runtime cannot be dropped. |
| `module-imports` | *(SDK has no import enumeration)* | See Blocker 1. |
| `module-exports` | *(SDK has no export enumeration; `Instance::find_export_func` looks up by name but returns only funcs, not memories/tables/globals)* | See Blocker 1. |
| `instantiate` | `Instance::new_with_args(module, stack_size, heap_size)` | WAMR's instantiate consumes host imports via a registered `NativeSymbol` list — set at **runtime construction time**, not per-instantiate. See Blocker 2. |
| `instance-export-func` | `Function::find_export_func(instance, name)` | Direct. Wrap in `WamrFunctionRef`. |
| `instance-export-memory` | `wasm_runtime_get_memory` (WAMR C API — surface not yet in the SDK) | See Blocker 1. |
| `instance-export-{table,global}` | *(No SDK surface today)* | See Blocker 1. Report Unsupported for MVP; adapter-wasm-cm's canon opts rarely reference these. |
| `func-type-of` | `Function` does not expose signature in `wamr-rust-sdk` today | Cache at instantiate-time via WAMR C API `wasm_func_get_param_count / _get_result_count / _get_param_types` (surface not yet in Rust SDK). See Blocker 1. |
| `call` | `Function::call(&instance, &params: Vec<WasmValue>)` | Marshal `core-value` ↔ `wamr_rust_sdk::value::WasmValue` per arm. V128 supported by SDK's `decode_to_v128`. |
| `memory-size-pages` | `wasm_runtime_get_current_memory_size / WASM_PAGE_SIZE` (C API) | Not in SDK today. Follow `host-wamr` pattern of adding a helper. |
| `memory-grow` | `wasm_runtime_enlarge_memory` (C API) | Not in SDK. |
| `memory-read` / `memory-write` | `wasm_runtime_addr_app_to_native` + raw `*mut u8` slice | Not in SDK. WAMR uses linear-address translation for module-heap safety; every host read/write must go through the translation call. Non-trivial. |
| `memory-read-{u8..f64}` / `memory-write-{u8..f64}` | Same as bulk read/write but bounded to 1/2/4/8 bytes | Trivial once the address-translation helper exists. |
| `table-*` / `global-*` | No SDK surface | Rust reference impl returns Unsupported for table-grow/get/set anyway (see `lib.rs:754–781`); match that. Globals mostly the same. |
| `guest-dispatch [constructor]` | `Function::find_export_func` + validate signature via cached type | Once `func-type-of` works, straightforward. |
| Function-binding dispatch | Build a `#[no_mangle] extern "C"` shim that trampolines to the guest's `wasmcm_dispatch` via `wamr-rust-sdk::host_function::pack_host_function` | See Blocker 3. |

## Top three blockers

1. **`wamr-rust-sdk` is missing large chunks of the C API surface
   this WIT interface needs.** No export enumeration, no import
   enumeration, no `get_memory` / `get_table` / `get_global`, no signature
   reflection on `Function`, no `enlarge_memory`, no address-translation
   helper. The underlying WAMR C API (`wasm_export.h`,
   `wasm_c_api.h`) has all of this, but it is not surfaced by the SDK's
   Rust binding. **Two paths forward:**
   (a) Contribute the missing surface upstream to `wamr-rust-sdk`. Not
   fast — the fork at `/Users/zacharywhitley/git/wamr-rust-sdk-fork/`
   exists precisely because upstream has stalled. Estimate 800–1500 LOC
   of `extern "C"` bindings + safe wrappers.
   (b) `hosts/wamr-cm/` uses `wamr-sys` (the raw `-sys` crate the SDK
   wraps) directly for the missing surface, and calls `wamr-rust-sdk`
   for the covered surface. Uglier but faster; matches how
   `wasmos/crates/host-wamr/src/lib.rs` uses `wasm_runtime_init_thread_env`
   directly at line 62.
   Recommend (b) as the MVP, (a) as follow-up upstreaming once the API
   surface stabilizes.

2. **WAMR's imports model is fundamentally different from wasmtime's.**
   wasmtime's `Instance::new(store, module, imports: &[Extern])` takes
   imports at instantiate-time. WAMR's `wasm_runtime_register_natives`
   registers host functions **globally on the runtime** by
   `(module_name, function_name, signature_string, function_ptr)`
   tuples, then `wasm_runtime_instantiate` links by name against the
   pre-registered set. The `dispatcher-frame v1` callback pattern maps
   badly onto this: each `wasmcm:host/core-engine::instantiate` call
   would need to register a fresh batch of natives with unique names
   (because they carry different callback-ids), and there's no
   deregistration API. Two sub-options:
   (a) Reserve one native per possible callback-id up to some ceiling
   (say 4096) and index into a runtime-owned table at dispatch time —
   O(1) per call, O(N) startup memory.
   (b) Extend `wamr-rust-sdk` (or use `wamr-sys` directly) to expose
   `wasm_runtime_unregister_natives` (present in WAMR since 2.0 as
   `wasm_native_unregister_natives`) and register/unregister per
   instantiate. Cleaner but slower per instantiate.
   Recommend (a) for the MVP.

3. **WAMR does not run components.** `adapter-wasm-cm.wasm` is a
   Component Model binary (version `0x0d`). WAMR only executes core
   modules. This means the WAMR `wasmcm:host/core-engine` impl cannot
   directly host `adapter-wasm-cm.wasm` in WAMR the way the Rust
   impl does in wasmtime. Two topologies to consider:
   (a) **Rust wasmtime hosts adapter-wasm-cm; WAMR is the sub-engine
   for the core modules that adapter-wasm-cm asks core-engine to
   `compile` / `instantiate`.** The `wasmcm:host/core-engine` impl runs
   in a Rust process that also embeds wasmtime for the outer
   composition. Preserves the WIT contract at the price of dragging
   wasmtime into the WAMR-embedded target — likely unacceptable for
   the IoT class of embedder that wants WAMR *because it is smaller
   than wasmtime*.
   (b) **Componentize adapter-wasm-cm into a single flat core module +
   generated glue** and pre-lift its imports to raw core-Wasm calls,
   sidestepping the CM runtime. This is the ADR-004 Layer-3 direction
   in extremis; requires a "flatten-CM-to-core" pipeline that does not
   exist today.
   (c) Deferred: **wait for WAMR's Component Model support** —
   in-progress upstream, not shipping. WAMR's roadmap has it but no
   date.
   Recommend (a) for the interim (get the WIT contract right; ship a
   working embedder; accept the wasmtime dependency) and (b) as the
   long-term IoT-friendly answer. Flag prominently in the crate README
   that WAMR-here means "WAMR runs the core modules underneath a
   wasmtime-composed CM stack."

## Sketch — crate scaffold

```
hosts/wamr-cm/
├── Cargo.toml       # off-by-default `wamr` feature; wit-bindgen wiring
├── src/
│   ├── lib.rs       # WamrCoreEngineView + Host impl (mirrors rust-cm/src/lib.rs)
│   ├── resources.rs # WamrModule/WamrInstance/... 'static lifetime laundering
│   ├── dispatcher.rs # callback-id table + NativeSymbol pool per Blocker 2
│   └── codec.rs     # shared with rust-cm — port or vendor
└── wit/             # symlinks to workspace-root wit/
```

`Cargo.toml` shape:

```toml
[package]
name = "wasmcm-cm-host-wamr"
version = "0.1.0"
edition = "2024"

[features]
default = []
wamr = ["dep:wamr-rust-sdk", "dep:wamr-sys"]

[dependencies]
wasmtime = "47.0.2"      # for the Component-Model host trait wiring per Blocker 3(a)
wit-bindgen-rt = { version = "0.44", features = ["async"] }
wamr-rust-sdk = { version = "1", optional = true }
wamr-sys      = { version = "1", optional = true }
```

Trait skeleton (mirrors `rust-cm/src/lib.rs:279…`):

```rust
pub struct WamrCoreEngineHost;
impl wasmtime::component::HasData for WamrCoreEngineHost {
    type Data<'a> = WamrCoreEngineHostView<'a>;
}
pub struct WamrCoreEngineHostView<'a> {
    pub table: &'a mut ResourceTable,
    pub dispatcher: Option<DispatcherRegistry>,
}
impl ce::Host for WamrCoreEngineHostView<'_> {
    fn compile(&mut self, bytes: Vec<u8>) -> Result<Resource<ce::Module>, ce::Error> {
        let rt = wamr_runtime()?;  // OnceLock singleton per host-wamr pattern
        let module = wamr_rust_sdk::module::Module::from_vec(rt, bytes, "component-core")
            .map_err(compile_err)?;
        let handle = self.table.push(WamrModule { inner: unsafe { extend_lifetime(module) } })
            .map_err(io_err)?;
        Ok(to_wrapper::<WamrModule, ce::Module>(&handle))
    }
    // ...one method per WIT op
}
```

## Rollout

1. Land ADR-013 (this doc) and get sign-off on Blocker 3's topology
   choice — this dictates whether `wasmtime` stays a dependency.
2. Contribute or vendor the missing `wamr-sys` bindings for export /
   import enumeration, memory helpers, function-signature reflection
   (Blocker 1).
3. Design the dispatcher-natives pool (Blocker 2) — ceiling on
   simultaneous callback-ids, allocation strategy.
4. Port codec (`guest_dispatch.rs`) verbatim — same golden vectors as
   JS port.
5. Implement `hosts/wamr-cm/` with `--features wamr` skeleton first,
   real bodies second.
6. Conformance: same `wac plug` composition against `adapter-wasm-cm
   .wasm` as the Rust and JS ports.

## Enforcement

- No new WAMR-specific ops leak into the `core-engine.wit` contract —
  same as ADR-002 enforcement point 1.
- The `default` feature build must always compile without WAMR C
  sources.
- Every SDK-missing helper landed under `wamr-sys` gets an
  upstream-`wamr-rust-sdk` follow-up ticket, so the fork does not
  ossify.

## Related

- [`wasmcm-cm-host-family`](../../.claude/wasmcm-cm-host-family.md) —
  the family framing
- [`adr-0004-portable-adapter-primary`](../../.claude/adr-0004-portable-adapter-primary.md)
  (in wasmos) — Layer-1/2/3 layering that Blocker 3 intersects with
- `/Users/zacharywhitley/git/wasmos/crates/host-wamr/src/lib.rs` — the
  best-in-class Rust wrapping pattern to follow; see especially the
  `GlobalRuntime` `OnceLock` and `ensure_thread_env` idioms
