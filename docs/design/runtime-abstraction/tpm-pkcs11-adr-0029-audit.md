# ADR-0029 audit: tpm-wasm + pkcs11-wasm

**Status:** Slice 0 landed. Companion to
`tpm-pkcs11-adr-0029-plan.md`.

## Dep-target restated

Per user clarification (2026-09-25): the four migrated crates
target **`wasmos-runtime-api`**, not any specific
`wasmos-runtime-wasmtime-v*` adapter. Adapter choice is a runtime
injection detail lived at the caller / test / harness boundary.

Concrete split:

| Crate | Kind | Post-arc `Cargo.toml` deps |
|---|---|---|
| `vtpm-wasm` | library (a caller injects the runtime) | `wasmos-runtime-api` only |
| `hwtpm-host` | library | `wasmos-runtime-api` only |
| `pkcs11-bridge/harness` | binary (runs a wasmtime, decides the adapter) | `wasmos-runtime-api` + `wasmos-runtime-wasmtime-v48-sync` |
| `pkcs11-gateway-adapter/harness` | binary | same |

Matches the fc-*-wasmtime arc's renaming convention (crates
dropped their wasmtime dep and their name lost the `-wasmtime`
suffix). vtpm-wasm and hwtpm-host don't carry a wasmtime suffix
to drop but the principle is the same: the wasmtime type escape
is entirely behind the adapter.

## Per-crate surface inventory (pre-migration baseline)

Grep counts of `wasmtime` in `src/*.rs` for each target crate,
2026-09-25.

### `tpm-wasm/vtpm-wasm` (383 LoC total)

| File | LoC | `wasmtime` refs | Shape |
|---|---|---|---|
| `bindings.rs` | 5 | 1 | `wasmtime::component::bindgen!` |
| `engine.rs` | 300 | 10 | Engine/Config/Store/Component/Linker/WasiCtx/WasiView |
| `error.rs` | 25 | 3 | `wasmtime::Error` in From impls |
| `host.rs` | 30 | 0 | data only |
| `lib.rs` | 23 | 0 | re-exports |

Migration: full Shape A retire-bindgen. `types` interface is
data-only so `Host for WasmState` is a trivial empty impl.

### `tpm-wasm/hwtpm-host` (376 LoC total)

| File | LoC | `wasmtime` refs | Shape |
|---|---|---|---|
| `bindings.rs` | 6 | 1 | `wasmtime::component::bindgen!` |
| `device.rs` | 98 | 0 | pure Rust device abstraction (Linux /dev/tpmrm0 + trait) |
| `engine.rs` | 225 | 8 | Engine/Store/Component/Linker/WasiCtx/WasiView |
| `error.rs` | 26 | 3 | `wasmtime::Error` in From impls |
| `lib.rs` | 21 | 0 | re-exports |

Migration: `device` is the Shape B pilot in Slice 1 (already
pure Rust; only the `impl device::Host for WasmState`
in `engine.rs` needs the `#[host_iface(sync)]` rewrite). `engine.rs`
is Shape A, migrated with `vtpm-wasm` in Slice 3.

### `pkcs11-wasm/pkcs11-bridge/harness` (165 LoC main.rs)

10 `wasmtime` refs — Engine, Store, Component, Linker,
ResourceAny, WasiCtx*, WasiView, MemoryOutputPipe,
`bindgen!({path:"wit", world:"harness", with:{"pkcs11:util/util.pin-provider": HostPin}})`.

Migration: Slice 2. Retire `bindgen!` including the `with:{…}`
map (uses the `InstalledResources::mint_resource_any` +
alias-aware `install_host_call_multi` path added in fc arc's
Slice 6, `4c69b8fe`).

### `pkcs11-wasm/pkcs11-gateway-adapter/harness` (44 LoC main.rs)

3 `wasmtime` refs. Trivial Shape A entry-point smoke.

Migration: Slice 2, folded in with pkcs11-bridge/harness. Small
enough to serve as validation the Slice 2 pattern generalizes.

## Runtime-API surface inventory (target)

`runtime/api/src/` modules the migration will touch:

- `runtime.rs` — `Runtime` trait, `compile_component`,
  `instantiate`, `typed_export`. Shape A entry points bind here.
- `host_imports.rs` — `HostImports` builder; each `#[host_iface]`
  impl produces an `install_on(HostImports) -> HostImports`.
- `context.rs` — `HostCallContext<'_>` passed to every host_iface
  method; access to resources / instance state / cancellation.
- `component.rs` — component metadata, compiled artifact handle.
- `resource.rs` — resource abstraction (owned/borrow) that
  replaces `wasmtime::component::ResourceAny` in guest-facing
  code.
- `wit_enum.rs` — `WitEnum` / `WitVariant` / `WitRecord` /
  `WitFlags` derives for the WIT-mirroring data types.
- `value.rs` — `Value` / `Bytes` bridge for lifted/lowered
  arguments in the raw `Func::call` path.
- `wasi.rs` — `WasiEnvironment` (replaces `WasiCtxBuilder` +
  `WasiView` boilerplate).

The `#[host_iface]` procedural macro lives in
`runtime/api-macros/`. Import as
`use wasmos_runtime_api::{HostImports, HostCallContext,
Runtime, WasiEnvironment, host_iface, WitVariant, WitRecord}`.

## WIT-drift status

**`object.handle → object.get-handle` is resolved**; other WIT
drift breaks host-adapter's build today.

The user's pre-consolidation WIP included commit `395347416`
(`fix(host-adapter): rename handle to get_handle in test call
sites`), so `host-adapter/src/lib.rs:4440` already defines
`fn get_handle(&self) -> u32` and `grep .handle()` on
host-adapter/src returned no lingering old-name call sites.

However, `cargo check` on
`pkcs11-wasm/pkcs11-wasm-host/host-adapter/` post-consolidation
fails with 7 pre-existing errors from OTHER pkcs11-wit changes
made between the pinned pkcs11-wit sha `6feed5ed` (the WIP was
built against this) and the current in-tree pkcs11-wit HEAD
`6cddb09`:

- `E0432 unresolved import bindings::pkcs11::core::core::AttributePayload`
- `E0407 method digest_encrypt_update is not a member of trait session_iface::GuestSession`
- `E0407 method decrypt_digest_update` (same)
- `E0407 method sign_encrypt_update` (same)
- `E0407 method decrypt_verify_update` (same)
- `E0574 expected struct, variant or union type, found enum AttributeValue`
- `E0609 no field payload on type &AttributeValue`

All 7 are wit-bindgen mismatches between generated bindings and
the source code. **Out of scope for this arc** — host-adapter is
guest-side wit-bindgen only (no wasmtime consumption); the WIT
drift is a separate follow-on tracked in the pkcs11-wasm
consolidation memory. This audit's `cargo check` on host-adapter
after dropping the stale wasmtime dep still hits these same 7
errors, so the dep drop is neutral to the failure (the dep was
genuinely unused).

## Housekeeping in this commit

- `pkcs11-wasm/pkcs11-wasm-host/host-adapter/Cargo.toml`:
  `wasmtime = "46.0.1"` dep removed. Verified with grep that
  none of the crate's Rust source references any wasmtime type.
  Zero-behavior change; only a dep-declaration cleanup.

## What Slice 0 does NOT do

- Does not touch any of the 4 migration targets.
- Does not add any `[patch]` blocks — those land in Slices 1
  and 2 alongside the first actual `wasmos-runtime-api`
  consumer in each nested workspace.
- Does not touch `hwtpm-wasm` (cdylib guest, not a wasmtime
  consumer).
- Does not touch `libtpms-wasm` (C+wasi-sdk Makefile build, not
  a wasmtime consumer).
