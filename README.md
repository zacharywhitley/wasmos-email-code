# pkcs11-webauthn-adapter

Layer-4 alternative for the [openssl-wasm component stack](https://github.com/tegmentum/openssl-provider-wit/blob/main/ARCHITECTURE.md). Exports a *subset* of `pkcs11:host` backed by `navigator.credentials.{create, get}`. Lets browser-hosted wasm components use WebAuthn-registered credentials (YubiKey, Touch ID, Windows Hello) as if they were PKCS#11 keys — without a gateway server or HSM.

## Where it fits

```
[pkcs11-bridge / pkcs11-store-adapter]   (Layer 2-3, unchanged)
        ↓ pkcs11:host
┌──────────────────────────────┐
│  pkcs11-webauthn-adapter     │  ← THIS COMPONENT (Layer 4)
└──────────────┬───────────────┘
               ↓ tegmentum:webauthn-bridge
       [wasi-polyfill webauthn-bridge plugin]
               ↓
   navigator.credentials.{create, get}
               ↓
   YubiKey / Touch ID / Windows Hello / Android Biometric / etc.
```

Drop-in replacement for `pkcs11-provider+softhsm` (Recipe 2) or `pkcs11-gateway-adapter+ws-gateway-server` (Recipe 3) in the canonical compositions.

## Coverage

| Method | Status |
|---|---|
| `slot-manager.{get-slot-list, open-session, get-mechanism-list}` | ✓ — single virtual slot, advertises CKM_ECDSA + CKM_RSA_PKCS |
| `session.find-objects-{init,next,final}` | ✓ — queries `bridge.list-credentials(rp-id)` |
| `session.sign` | ✓ — calls `bridge.sign` → `navigator.credentials.get` |
| `session.generate-key-pair` | ✓ (opt-in) — calls `bridge.register` → `navigator.credentials.create` |
| `object.get-attributes` | ✓ — CKA_VALUE = SPKI, CKA_LABEL, CKA_KEY_TYPE, CKA_CLASS, CKA_SIGN, CKA_EXTRACTABLE |
| Everything else | `CKR_FUNCTION_NOT_SUPPORTED` |

**Deliberately unsupported** (no WebAuthn analog):
- `decrypt` / `derive-key` / `wrap-key` — WebAuthn never exposes the private key
- `verify` — verify with the SPKI on a separate path (e.g. openssl `signature.verify`)
- Multipart `*-init/update/final` — WebAuthn is one-shot
- `login` / `set-pin` — auth happens via the WebAuthn UI prompt
- `object.destroy` — only the authenticator UI can delete credentials

## Registration UX (the trade-off)

WebAuthn requires explicit user gesture for both registration (`create`) and assertion (`get`). The adapter supports two paths:

1. **Out-of-band registration (recommended)**: Use a separate web flow (`/register` page) to enroll credentials. Adapter's `find-objects-init` then enumerates them via `bridge.list-credentials`. No surprise prompts during PKCS#11 calls.

2. **`generate-key-pair` triggers WebAuthn register**: opt-in via the PKCS#11 mechanism. Calling `C_GenerateKeyPair(CKM_ECDSA_KEY_PAIR_GEN)` pops the authenticator UI. PKCS#11-natural but surprising for callers who expect a silent key-gen.

The polyfill plugin chooses between them via a constructor option; default is path 1.

## Quick start

Build:
```sh
cargo build --target wasm32-wasip2 --release
```

Compose into the openssl-wasm stack (browser tier):
```sh
WITH_PKCS11_WEBAUTHN=1 bash ~/git/python-wasm/scripts/compose-python-component.sh
```

The `tegmentum:webauthn-bridge` import is satisfied at jco-instantiate time by `@tegmentum/wasi-polyfill`'s `webauthn-bridge` plugin (which calls `navigator.credentials.*`).

## License

Apache-2.0.
