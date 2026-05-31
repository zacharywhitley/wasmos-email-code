# pkcs11-gateway-adapter

Layer-4 browser-side adapter that exports the full [`pkcs11:host`](wit/deps/) surface and satisfies each call by tunnelling through a [`@tegmentum/ws-gateway-server`](https://github.com/tegmentum/ws-gateway-server) WebSocket — lets browser-hosted wasm components reach a real PKCS#11 token (SoftHSM, YubiHSM, Luna, etc.) running on a gateway machine without putting the token's PIN into browser memory.

## Where it fits

```
[browser tab — jco-transpiled wasm]
        │
        ▼  pkcs11:host (slot-manager + session + object + crypto)
┌─────────────────────────┐
│ pkcs11-gateway-adapter  │  ← THIS COMPONENT (Layer 4)
└────────────┬────────────┘
             │  tegmentum:pkcs11-tunnel/tunnel  (one method: send-request)
             ▼
[wasi-polyfill ws-gateway plugin]  (JS-side)
             │  KSW1 Pkcs11Request/Response frames over WebSocket
             ▼
[@tegmentum/ws-gateway-server]  (Node, gateway machine)
             │  pkcs11js
             ▼
[libpkcs11.so] → SoftHSM / YubiHSM / Luna / any PKCS#11 module
```

Used in the [openssl-wasm](https://github.com/tegmentum/openssl-wasm) browser tier: the WITH_PKCS11_GATEWAY compose path plugs this adapter as the pkcs11:host export, satisfying [pkcs11-bridge](https://github.com/tegmentum/pkcs11-bridge) + [pkcs11-store-adapter](https://github.com/tegmentum/pkcs11-store-adapter) for HSM-backed TLS in the browser.

## Coverage

33 of 34 `pkcs11:host` methods wired (only `Credential::Provider` PIN sourcing is intentionally unsupported — host-side PIN UI doesn't translate over the tunnel; URIs carry `pin-value=` inline per RFC 7512):

- **slot-manager** (12 methods): get-info / initialize / finalize / init-token / get-slot-list / get-slot-info / get-token-info / wait-for-slot-event / close-all-sessions / get-mechanism-list / get-mechanism-info / open-session
- **session** (~30 methods): full lifecycle + login/logout / object find / one-shot sign/verify/decrypt/encrypt/digest / multipart init/update/final/abort for all 5 op kinds / generate-key / generate-key-pair / derive-key / wrap-key / unwrap-key / seed-random / generate-random / create-object / copy-object / bind-object
- **object** (4 methods): get-handle / get-size / get-attributes / set-attributes / destroy
- **search** (2 methods): next / finish
- **crypto multipart** (5 resources × 3 methods): encryptor / decryptor / signer / verifier / digester (update / final / abort each)

Wire codec details: per-fn-id encoding in [src/codec.rs](src/codec.rs), byte-for-byte agreement with the JS side in [`@tegmentum/wasi-polyfill/plugins/ws-gateway`](https://github.com/tegmentum/wasi-polyfill).

## Quick start

Build:
```sh
cargo build --target wasm32-wasip2 --release
```

Compose into a browser-tier stack: see [python-wasm/scripts/compose-python-component.sh](https://github.com/tegmentum/python-wasm/blob/main/scripts/compose-python-component.sh) `WITH_PKCS11_GATEWAY=1` flow for the wac plug chain that wires this adapter to satisfy `pkcs11:host` for everything below it.

The `tegmentum:pkcs11-tunnel/tunnel` import is satisfied at jco-instantiate time by `wsGatewayPkcs11TunnelPlugin` from `@tegmentum/wasi-polyfill/plugins/ws-gateway` (NOT pre-composed into the wasm).

## Design decisions

| Decision | Rationale | See |
|---|---|---|
| Info structs use per-field codec, not serde JSON | Saves ~120 KB on wasm; lockstep with TS encoder | `src/lib.rs` info-struct decoders |
| Multipart resources hold `{session, op-kind}` only | PKCS#11's CKR_OPERATION_ACTIVE enforces single-op-per-session — no need to mint per-resource row-ids | `AdapterEncryptor`/`Decryptor`/`Signer`/`Verifier`/`Digester` |
| `bind-object` uses gateway refcount | Multiple Object resources for one row-id without double-free | `ObjectBind` fn-id; `bindObject()` in gateway server |
| `key-reference` for STORE-loaded keys (not `keydata`) | OSSL_OBJECT_PARAM_REFERENCE → keymgmt.load round-trip needs opaque bytes, not a resource handle | Mirrors the design in pkcs11-store-adapter |

## License

Apache-2.0.
