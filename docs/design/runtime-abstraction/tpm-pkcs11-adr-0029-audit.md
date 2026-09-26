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

## WIT-drift status — RESOLVED

**All pkcs11-wit drift on host-adapter is fixed.** Two commits:

- `395347416` (pre-consolidation WIP): `object.handle →
  object.get-handle` rename call sites.
- `5a74bf8d2` (2026-09-25): the other 7 wit-bindgen mismatches
  the audit originally noted — `AttributePayload` / `AttributeValue`
  collapse (the old nested record→variant flattened into a single
  variant with cases `boolean(bool)` / `uint32(u32)` / etc.) and
  4 dual-op session methods (`digest_encrypt_update` and 3
  siblings) removed from the WIT. ~20 caller sites collapsed
  from `attribute_value_from_payload(AttributePayload::X(y))` to
  `AttributeValue::X(y)`; dead `attribute_value_from_payload`
  helper deleted; trait-impl methods removed with a comment
  explaining the inherent methods on `NativePkcs11` are retained
  in case the dual-op surface returns.
- `ce199e6e2`: `#[allow(dead_code)]` on the 8 retained inherent
  dual-op methods.
- `cac312b4a`: post-drift cleanup — dropped the intermediate
  `raw_len` / `length` bindings that were kept as a minimum-diff
  workaround alongside the drift fix.

`cargo build -p pkcs11-host-adapter` now clean (0 errors, 0
warnings on the previously-flagged sites).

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

## Post-audit slice landings

- **Slice 1 (pilot, `0fccae393`).** hwtpm-host `DeviceHost` via
  `#[host_iface(sync)]` in a new `wasmos_install` module,
  parallel to the wasmtime bindgen impl in `engine.rs`. Uses
  direct `path = "../../runtime/api"` dep (no `[patch]` block).
  `cargo check -p hwtpm-host` clean; 2 unit tests pass.
- **Slice 2a (`7fb165d1f`).** pkcs11-gateway-adapter/harness on
  `wasmos-runtime-api` + `wasmos-runtime-wasmtime-v48`. Parse
  validation only (no instantiation, no host stubs, no exports
  called); `main` flipped to `#[tokio::main(flavor =
  "current_thread")]` because `Runtime::compile_component` is
  async. `cargo check` in the harness clean.
- **Slice 2b (`24b84b2cf`).** pkcs11-bridge/harness full Shape-A
  migration; `HostPinResource` via `#[host_iface(sync)]`, WASI
  env with preopens + env + stderr capture via
  `WasiEnvironment::sandboxed()`, guest exports through untyped
  `call_export` + `Value` tree lifting. `cargo build` clean.
- **Slice 3a (`df522b5b4`).** vtpm-wasm engine retire — bindings.rs
  hand-authored with WitEnum/WitFlags/WitRecord, engine.rs on
  SyncRuntime + call_export helpers, error.rs off wasmtime::Error.
- **Slice 3b (`f26c7e429`).** hwtpm-host engine retire — same
  pattern as 3a; Slice 1's DeviceHost becomes production wiring
  via `install_on(HostImports)` in `HwTpmEngine::from_bytes`.
- **Typed-export refactor (`c2d149304`).** vtpm-wasm + hwtpm-host
  swapped from untyped `call_export` + per-shape lift helpers to
  typed `SyncInstance::call_typed_export<Args, Ret>` with
  `impl_typed_host_for_wit_bridge!` opt-ins for each WIT-mirror
  type. Method bodies collapse to 2-3 lines. vtpm-wasm engine.rs
  404→272 (-33%), hwtpm-host 334→181 (-46%).
- **Typed-export refactor for bridge harness (`93f1323bf`).**
  pkcs11-bridge/harness gains the same treatment. 7 WIT mirrors
  (DigestAlgorithm/RsaInfo/EcInfo/RsaPssParams/KeyAlgorithm/
  SignatureMechanism/BackendError) + macro opts. Guest-exported
  resource handle stays `Value::Resource` (opaque) since typed
  dispatch for guest-side resources isn't in the current
  Priority-3 surface.
- **Runtime smoke examples.**
  - `pkcs11-gateway-adapter/harness` — parse-validate on built
    wasm32-wasip2 adapter (`7fb165d1f`, verified end-to-end).
  - `vtpm-wasm/examples/smoke.rs` (`c2d149304` era) — loads
    `~/git/libtpms-wasm/dist/tpm-ephemeral.component.wasm`
    (WASI_SDK_PATH → wasi-sdk-34), calls `get-version` returning
    `0x00000A00` (libtpms 0.10.0 = submodule pin).
  - `hwtpm-host/examples/smoke.rs` — hwtpm-wasm cdylib + MockDevice
    DeviceHandler; 7-step lifecycle/commands/tis round-trip.
  - `pkcs11-bridge/harness` full end-to-end (`d1e9a8c16`,
    `93f1323bf`) — composed 3-layer stack (bridge + provider +
    softhsm2 via `wac plug`) + persistent tokens dir provisioned
    by softhsm-wasm's keystore-pkcs11. All three signature
    algorithms sign + verify: Ed25519 (`d1e9a8c16`), RSA-2048
    + ECDSA-P256 (verified via bridge's `init=true;algorithm=…`
    bootstrap path).
- **WIT dedup (`—` in-tree symlink commits).** 36 duplicate WIT
  trees in the pkcs11-wasm adapters replaced with symlinks to
  central `pkcs11-wit/pkcs11-*/`; only
  `pkcs11-gateway-adapter/wit/deps/pkcs11-tunnel/` remains as
  legitimate local-only (no central peer).
- **Runtime lift bug fixed inline.** `list<u8>` returns
  canonicalise to `Value::Bytes` but `Vec<T>::from_values` only
  accepts `Value::List`. Switched internal type to `Result<Bytes,
  u32>` + `.to_vec()` at the crate boundary. Zero-behavior
  change on public API; discovered while running the hwtpm-host
  smoke.
- **Bridge lib.rs improvements** (`d1e9a8c16` for wasmos, mirrored
  upstream in sibling `~/git/pkcs11-bridge/`): `slot-any=true`
  URI attr (non-destructive slot enumeration — SoftHSM aborts on
  out-of-range slot access with a WASM trap, so enumeration must
  happen BEFORE open_session), Ed25519/Ed448 detection (via
  CKA_EC_PARAMS OID sniff `2B 65 70` / `2B 65 71` and
  ByteString-encoded CKA_KEY_TYPE fallback), RFC-8410 Ed25519
  SPKI construction in `spki.rs`.

## Concrete anchors for Slice 2b + Slice 3

Deep-dive research (2026-09-25) surfaced the following working
templates in the wasmos tree. Copy from these when executing the
remaining slices.

### Resource-typed `#[host_iface(sync)]`

Working example: **`fortunecookie/runtime/crates/fc-runtime-host/src/lib.rs:766-975`**.

```rust
#[derive(Debug, HostResourceType)]
#[wit_resource(interface = "…", name = "…")]
pub struct SomeResource;

#[host_iface(sync)]
impl SomeHost {
    #[method("[constructor]<res>")]
    fn constructor(&self, _ctx: &mut HostCallContext<'_>, …)
        -> RuntimeResult<Resource<SomeResource>> { … }

    #[method("[method]<res>.<name>")]
    fn foo(&self, _ctx: &mut HostCallContext<'_>, this: Resource<SomeResource>, …)
        -> RuntimeResult<T> { … }

    #[method("[drop]<res>")]
    fn drop_(&self, _ctx: &mut HostCallContext<'_>, this: Resource<SomeResource>)
        -> RuntimeResult<()> { … }
}
```

The `#[method("…")]` attribute uses the WIT canonical form
(`[method]resource.name`, `[constructor]resource`, `[drop]resource`).
`Resource<T>::handle()` returns the u32 rep. `Resource::<T>::from_raw(rep, true)`
mints an owned handle on the host side.

For **pkcs11-bridge/harness** specifically: the `pin-provider`
WIT resource has no constructor (guests never call `new`); the
harness stubs `request-secret` (returns empty bytes) and `clear`
(no-op) and satisfies the world's import declaration purely to
prevent an instantiate-time missing-import failure.

### WASI environment builder

Working example: **`wasm-machine/crates/webmachine-execd/src/backend/wasm.rs:238-260, 302-337`**.
Builder methods live in **`runtime/api/src/wasi.rs:369-575`**.

```rust
let (env, stderr_buf) = WasiEnvironment::sandboxed()
    .with_env("SOFTHSM2_CONF", "/config/softhsm2-wasi.conf")
    .with_preopen(Preopen::read_only(&cfg_dir, "/config"))
    .with_preopen(Preopen::read_write(&data_dir, "/data"))
    .with_stderr_capture();

let ctx = ExecutionContext::new()
    .with_wasi(env)
    .with_host_imports(imports);
```

`.with_stderr_capture()` returns `(env, Arc<Mutex<Vec<u8>>>)`; the
buffer is drained after the guest run. `.with_stdio_sink(Arc<dyn
WasiStdioSink>)` is the trait-based alternative
(webmachine-execd's `InterleavedSink` uses it for combined
stdout+stderr). No `MemoryOutputPipe` equivalent needed.

### Full Shape-A entry point (bin/harness)

Working example: **`runtime/wasmtime/v48/tests/host_imports.rs:77-129`**.

```rust
let runtime = WasmtimeV48Runtime::new(RuntimeConfig::default())?;
let component = runtime.compile_component(
    ComponentSource::Bytes { bytes: bytes.into(), name: Some(…) },
    Default::default(),
).await?;
let imports = HostImports::new().register("iface", Arc::new(HostImpl));
let mut instance = runtime.instantiate(
    &component,
    ExecutionContext::new().with_wasi(env).with_host_imports(imports),
).await?;
let results = instance.call_export("run", &[Value::U32(41)]).await?;
```

### Sync-facade path

`SyncRuntime` at **`runtime/wasmtime/v48/src/sync_runtime.rs:195-354`**
lets the caller stay fully sync (builds a private multi-thread
tokio runtime internally). Requires the `sync-facade` feature
gate on `wasmos-runtime-wasmtime-v48`:

```rust
// Cargo.toml:
wasmos-runtime-wasmtime-v48 = { path = "…", features = ["sync-facade"] }

// main.rs:
let sync_rt = SyncRuntime::new(RuntimeConfig::default())?;
let component = sync_rt.compile_component(src, Default::default())?;
let mut inst  = sync_rt.instantiate(&component, ctx)?;
let vs        = inst.call_export("run", &[Value::U32(1)])?;
let (n,): (u32,) = inst.call_typed_export("add", (5u32, 7u32))?;
```

Rec: pkcs11-bridge/harness stays sync via `SyncRuntime`; register
the `HostPin` stub via `HostImports::register_sync<S: SyncHostCall>`
(`runtime/api/src/host_imports.rs:751-759`).

### Guest exports with variants + resources

Untyped path (works today, always): **`runtime/wasmtime/v48/tests/call_export.rs:36-64`**.
Typed via `SyncInstance::call_typed_export<Args, Ret>` — same
crate's sync_runtime.rs:74-83 docstring.

For `Result<Vec<u8>, BackendError>` where `BackendError` is a
variant: match `Value::Result(Box<Result<Value, Value>>)` where
the Err side is `Value::Variant { case: "…", payload: Some(…) }`.
Or derive `WitVariant` on a Rust `BackendError` mirror type and
use `call_typed_export`; `WitVariant` case shape must be single-tuple
`Case((K, V))`, not multi-field `Case(K, V)` — the fc arc landed
the wrong shape first (see `fc-broker-attenuation-host/src/lib.rs:72-79`).

### Gotchas the fc arc surfaced

- **Resource discriminant match.** A host-minted `ResourceAny` MUST
  come from the same `InstalledResources` that registered the type;
  minting from another bridge → type-mismatch trap at guest call
  (`runtime/wasmtime/v48/src/sync_bridge_resource.rs:340-360`).
- **`install_host_call_multi` alias-aware.** Only needed when one
  resource is exported under multiple interface names. HostPin is
  single-name (`pkcs11:util/util`) — use `install_host_call`
  singular.
- **`linker.allow_shadowing(true)`** needed when the wasmos-side
  install would shadow bindgen defaults. If bindgen retires
  entirely, may not apply.
- **Missing-import policy.** With `WasiEnvironment` set, missing
  imports fail at instantiate. Every host_iface interface the
  guest imports must be declared.
- **Resource-mint APIs leak `wasmtime` types.** `install_host_call_multi`
  + `InstalledResources::mint_resource_any` take `&wasmtime::Engine`,
  `&mut Linker<S>`, `&Component` — fine for a binary picking the
  adapter, but a library-only crate can't wire resources end-to-end
  through wasmos-runtime-api alone today.

### Slice 2b + 3 estimate after research

- **Slice 2b (pkcs11-bridge/harness, 165 LoC → ~300 LoC):** HostPin
  stub (~30 LoC) + WASI setup (~15 LoC) + Runtime construction
  (~10 LoC) + 4 typed-or-untyped guest export calls with resource
  handle threading + variant lifting (~150 LoC).
- **Slice 3 (vtpm-wasm + hwtpm-host, ~570 LoC → ~600 LoC):** engine
  retire in both crates. vtpm-wasm has an empty `types::Host`
  block (data-only interface) so no Shape-B work. hwtpm-host
  consumes Slice 1's `DeviceHost` via `install_on(HostImports)`.
  Every lifecycle/commands/tis/decode-blob export gets lifted
  through `call_export` or `call_typed_export`.

Both are non-trivial. Attempt in order 2b → 3; verify per slice
with `cargo check -p <crate>` and any existing tests.
