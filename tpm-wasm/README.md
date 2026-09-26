# `tpm-wasm/` — TPM 2.0 substrate

Nested workspace under wasmos consolidating the TPM 2.0 host + guest
+ WIT + native-library stack in one tree. See
[`docs/design/tpm-wasm-consolidation.md`](../docs/design/tpm-wasm-consolidation.md)
for the consolidation shape and
[`docs/design/runtime-abstraction/tpm-pkcs11-adr-0029-audit.md`](../docs/design/runtime-abstraction/tpm-pkcs11-adr-0029-audit.md)
for the ADR-0029 migration record.

## Layout

| Directory | Kind | Purpose |
|---|---|---|
| `tpm-wit/` | WIT-only | The `tegmentum:tpm@0.1.0` package — `commands`, `config`, `device`, `io`, `lifecycle`, `state`, `storage`, `tis`, `types` interfaces + `world.wit` (`ephemeral-tpm` / `hardware-tpm` / `software-tpm`). Every sibling consumes it via `../tpm-wit/wit`. |
| `vtpm-wasm/` | Rust library | In-process host that drives the `libtpms` WASM component. Consumes the `ephemeral-tpm` world. |
| `hwtpm-host/` | Rust library | In-process host that pass-throughs to a physical TPM device (Linux `/dev/tpmrm0` by default via a pluggable `DeviceHandler`). Consumes the `hardware-tpm` world. |
| `hwtpm-wasm/` | cdylib wasm guest | Bridges the `hardware-tpm` WIT contract to `device.send`. Build with `cargo build --target wasm32-wasip2`; excluded from the umbrella walk. |
| `libtpms-wasm/` | C + wasi-sdk Makefile build | Produces `tpm-ephemeral.component.wasm` (the component `vtpm-wasm` consumes). No `Cargo.toml`. `vendor/libtpms/` is a git submodule pinned to stefanberger/libtpms v0.10.0; `vendor/{openssl,wasi-sdk-34}/` are fetched by `scripts/{fetch,setup-wasi-sdk}.sh`. See [`docs/design/nested-native-vendor-pattern.md`](../docs/design/nested-native-vendor-pattern.md). |

## Runtime dispatch (post ADR-0029)

Both library crates program to `wasmos-runtime-api` and construct a
private `SyncRuntime` internally to preserve their sync public API.
Zero `use wasmtime::…` in either. Method bodies use
`SyncInstance::call_typed_export<Args, Ret>` with
`impl_typed_host_for_wit_bridge!` opts on the WIT mirrors
(`TpmVersion`/`StateType`/`TpmProperty`/`BlobType`/
`StateValidationFlags`/`InfoFlags`/`BufferSizeInfo`).

## Smoke examples

Real end-to-end verification against built components:

```
# sync facade — vtpm-wasm through the libtpms component
cargo run -p vtpm-wasm --example smoke
    → version = 0x00000A00 (libtpms 0.10.0, matches submodule pin)

# async — same, but through the raw async Runtime trait + tokio
cargo run -p vtpm-wasm --example smoke_async

# hwtpm-host with a mock DeviceHandler (no real /dev/tpmrm0 needed)
cargo run -p hwtpm-host --example smoke
    → 7-step lifecycle / commands / tis round-trip

cargo run -p hwtpm-host --example smoke_async
```

Prerequisites:
- `~/git/libtpms-wasm/dist/tpm-ephemeral.component.wasm` for
  vtpm-wasm smokes (built via `make all` in `libtpms-wasm/`; needs
  `WASI_SDK_PATH` or `scripts/setup-wasi-sdk.sh`).
- `tpm-wasm/hwtpm-wasm/target/wasm32-wasip2/release/hwtpm_wasm.wasm`
  for hwtpm-host smokes (built via `cargo build --target
  wasm32-wasip2 --release` in `hwtpm-wasm/`).

## Building

```
# Rust host libraries (native triple)
cargo build --workspace          # vtpm-wasm + hwtpm-host

# Wasm guest (built separately, excluded from workspace)
cd hwtpm-wasm && cargo build --target wasm32-wasip2 --release

# Native TPM component (C + wasi-sdk)
cd libtpms-wasm && make all      # fetches libtpms + openssl, then builds
```
