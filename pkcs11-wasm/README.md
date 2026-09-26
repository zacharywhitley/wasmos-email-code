# `pkcs11-wasm/` — PKCS#11 substrate

Nested workspace under wasmos consolidating the PKCS#11 WIT
contract + a native host adapter + six Layer-4 adapter cdylib
components. See
[`docs/design/pkcs11-wasm-consolidation.md`](../docs/design/pkcs11-wasm-consolidation.md)
for the consolidation shape and
[`docs/design/runtime-abstraction/tpm-pkcs11-adr-0029-audit.md`](../docs/design/runtime-abstraction/tpm-pkcs11-adr-0029-audit.md)
for the ADR-0029 migration record.

## Layout

| Directory | Kind | Purpose |
|---|---|---|
| `pkcs11-wit/` | WIT-only | Nine sub-packages (`pkcs11-{buffer,constants,core,crypto,object,registry,session,token,util}`) + `worlds/pkcs11.wit`. Every adapter's `wit/deps/pkcs11-*/` is a symlink into this tree (only `pkcs11-gateway-adapter/wit/deps/pkcs11-tunnel/` is local-only). |
| `pkcs11-wasm-host/` | native + cdylib | Host adapter (`host-adapter/` — real `libpkcs11.so` loader via `libloading`) + guest smoke component (`guest-smoke/`). Sub-projects have their own bare `[package]` blocks. |
| `pkcs11-bridge/` | Layer-3 cdylib + harness | Bridges the `tegmentum:key-backend` WIT world onto `pkcs11:host`. The `harness/` sub-project drives it end-to-end through `pkcs11-bridge + pkcs11-provider + softhsm2` (composed via `wac plug`). |
| `pkcs11-gateway-adapter/` | Layer-4 cdylib + harness | Browser-side adapter that tunnels PKCS#11 through a WebSocket gateway. Harness parse-validates the built component. |
| `pkcs11-store-adapter/` | Layer-4 cdylib | Layer-2 `OSSL_OP_STORE` backend — maps `pkcs11:` URIs (RFC 7512) to `C_FindObjects` walks. |
| `pkcs11-webauthn-adapter/` | Layer-4 cdylib | Backs PKCS#11 find/sign/register with WebAuthn via `navigator.credentials.*`. |
| `pkcs11-webcrypto-adapter/` | Layer-4 cdylib | Backs sign/verify/encrypt/decrypt with SubtleCrypto + IndexedDB. |
| `pkcs11-x509/` | Own `[workspace]` | `x509-path` (pure-Rust chain-to-anchor validation) + `x509-path-component` (cdylib wrapper). |

## Runtime dispatch (post ADR-0029)

- `pkcs11-bridge/harness` and `pkcs11-gateway-adapter/harness`
  depend on `wasmos-runtime-api` + `wasmos-runtime-wasmtime-v48`
  (bin-level adapter choice). Bridge harness uses
  `SyncInstance::call_typed_export<Args, Ret>` throughout with
  Rust WIT mirrors (`KeyAlgorithm`/`SignatureMechanism`/
  `BackendError`/etc. via `WitVariant`/`WitRecord`/`WitEnum`
  derives + `impl_typed_host_for_wit_bridge!` opts).
- `pkcs11-wasm-host/host-adapter` is guest-side `wit-bindgen`
  only — no wasmtime consumption. The `wasmtime = "46.0.1"`
  dep declaration was dropped in Slice 0 (stale).
- The 6 Layer-4 cdylib adapters (`pkcs11-{bridge,gateway,store,
  webauthn,webcrypto}-adapter` + `pkcs11-x509/x509-path-component`)
  are `wit-bindgen` guest components; built via
  `cargo build --target wasm32-wasip2 --release`.

## Building

```
# Wasm guest components (built separately, excluded from workspace walk)
for c in pkcs11-bridge pkcs11-gateway-adapter pkcs11-store-adapter \
         pkcs11-webauthn-adapter pkcs11-webcrypto-adapter; do
  (cd $c && cargo build --target wasm32-wasip2 --release)
done
(cd pkcs11-x509/x509-path-component && cargo build --target wasm32-wasip2 --release)

# Native host + harnesses
(cd pkcs11-wasm-host/host-adapter && cargo build --release)
(cd pkcs11-bridge/harness && cargo build --release)
(cd pkcs11-gateway-adapter/harness && cargo build --release)

# Pure-Rust portable core
(cd pkcs11-x509 && cargo test)   # runs x509-path unit tests
```

## Smoke examples

The `pkcs11-bridge/harness` drives the full stack end-to-end
against a real SoftHSM in-sandbox:

```
# 1. Compose the 3-layer stack (bridge + provider + softhsm2)
BRIDGE=pkcs11-bridge/target/wasm32-wasip2/release/pkcs11_bridge.wasm
PROVIDER=~/git/softhsm-wasm/pkcs11-provider/target/wasm32-wasip2/release/pkcs11_provider.wasm
SOFTHSM=~/git/softhsm-wasm/artifacts/softhsm2.component.wasm
wac plug "$BRIDGE"                  --plug "$PROVIDER"  -o /tmp/bridge-with-provider.wasm
wac plug /tmp/bridge-with-provider.wasm --plug "$SOFTHSM" -o /tmp/pkcs11-bridge-stack.wasm

# 2. Bootstrap a token (Ed25519 keypair labeled "attest")
TOKENS_DIR=/tmp/pkcs11-shared-tokens \
  ~/git/softhsm-wasm/keystore-pkcs11/harness/target/debug/keystore-harness \
    ~/git/softhsm-wasm/keystore-pkcs11/target/wasm32-wasip2/release/keystore-softhsm.wasm \
    ~/git/softhsm-wasm/tests/softhsm2-wasi.conf \
    attest

# 3. Sign + verify (sync)
TOKENS_DIR=/tmp/pkcs11-shared-tokens cd pkcs11-bridge/harness && \
  cargo run --release -- \
    /tmp/pkcs11-bridge-stack.wasm \
    ~/git/softhsm-wasm/tests/softhsm2-wasi.conf \
    'pkcs11:slot-id=0;slot-any=true;object=attest;pin-value=1234'

# Or async
TOKENS_DIR=/tmp/pkcs11-shared-tokens cargo run --example smoke_async --release -- ...
```

Runtime-verified for RSA-2048 (PKCS1 + PSS), ECDSA-P256/P384/P521,
and Ed25519. See the audit doc's "Real-runtime smoke" section for
the sig-algorithm smoke matrix.
