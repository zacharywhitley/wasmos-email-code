# pkcs11-webcrypto-adapter

Layer-4 alternative for the [openssl-wasm component stack](https://github.com/tegmentum/openssl-provider-wit/blob/main/ARCHITECTURE.md). Exports a broader subset of `pkcs11:host` backed by `crypto.subtle.*` + optional IndexedDB key storage. Lets browser-hosted wasm components use SubtleCrypto-managed non-extractable CryptoKey objects as if they were PKCS#11 keys.

## Where it fits

```
[pkcs11-bridge / pkcs11-store-adapter]   (Layer 2-3, unchanged)
        ↓ pkcs11:host
┌──────────────────────────────┐
│  pkcs11-webcrypto-adapter    │  ← THIS COMPONENT (Layer 4)
└──────────────┬───────────────┘
               ↓ tegmentum:webcrypto-bridge
       [wasi-polyfill webcrypto-bridge plugin]
               ↓
   crypto.subtle.{sign, verify, encrypt, decrypt, generateKey, importKey}
               ↓
   (CryptoKey storage: IndexedDB-persistent or in-memory)
```

Best fit: dev/test environments, ephemeral signing flows, projects that want non-extractable software keys without an HSM dependency.

## Coverage

Broader than `pkcs11-webauthn-adapter` because SubtleCrypto is a real key-management surface:

| Method | Status |
|---|---|
| `slot-manager.{get-slot-list, open-session, get-mechanism-list}` | ✓ — virtual slot, advertises ECDSA/RSA/AES-GCM/AES-KW |
| `session.find-objects-{init,next,final}` | ✓ — queries `bridge.list-keys(label-prefix)` |
| `session.sign / verify` | ✓ — one-shot SubtleCrypto.sign/verify |
| `session.encrypt / decrypt` | ✓ — one-shot SubtleCrypto.encrypt/decrypt (RSA-OAEP, AES-GCM) |
| `session.generate-key` (AES) | ✓ — SubtleCrypto.generateKey symmetric |
| `session.generate-key-pair` (ECDSA, RSA) | ✓ — SubtleCrypto.generateKey asymmetric |
| `session.create-object` (= importKey) | ✓ — SubtleCrypto.importKey from CKA_VALUE bytes |
| `object.get-attributes` | ✓ — CKA_VALUE=SPKI, CKA_LABEL, CKA_KEY_TYPE, CKA_SIGN/VERIFY/ENCRYPT/DECRYPT (per `key_ops`), CKA_EXTRACTABLE |
| `object.destroy` | ✓ — `bridge.delete-key` |
| Multipart `*-init/update/final` | ✗ — SubtleCrypto is one-shot |
| `derive-key`, `wrap-key`, `unwrap-key` | ✗ — Phase 2 (mechanism-specific work) |

## Storage backends

Picked at polyfill-plugin construction time (the adapter is agnostic):

- **IndexedDB-persistent** (default): CryptoKey objects are structured-cloneable; stored in IndexedDB and survive page reloads.
- **In-memory**: process-lifetime only; cleared on close. Useful for tests.

The `tegmentum:webcrypto-bridge` WIT is identical for both; only the polyfill's storage strategy differs.

## Quick start

Build:
```sh
cargo build --target wasm32-wasip2 --release
```

Compose into the openssl-wasm stack:
```sh
WITH_PKCS11_WEBCRYPTO=1 bash ~/git/python-wasm/scripts/compose-python-component.sh
```

For an in-memory storage backend (test / ephemeral signing):
```sh
WITH_PKCS11_WEBCRYPTO=1 WEBCRYPTO_STORAGE=memory bash ...
```

## License

Apache-2.0.
