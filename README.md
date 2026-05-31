# pkcs11-store-adapter

Layer-2 backend for OpenSSL 3's `OSSL_OP_STORE` operation. Exports [`openssl:store/store`](https://github.com/tegmentum/openssl-provider-wit/blob/main/store/store.wit), imports [`pkcs11:host`](https://github.com/tegmentum/pkcs11-bridge/blob/main/wit/deps/) — resolves `pkcs11:` URIs (RFC 7512) to cert DER bytes and opaque key-references through a real PKCS#11 token.

Lets `SSLContext.load_cert_chain('pkcs11:object=server-cert')` in Python (or any other OpenSSL 3 consumer) Just Work against an HSM-resident cert+key pair.

## Where it fits

```
[OpenSSL 3 consumer — e.g. python ssl module]
        │
        ▼
[openssl-wasm] ──OSSL_OP_STORE──> [openssl:store/store]
                                        │
                                        ▼
                              ┌─────────────────────────┐
                              │  pkcs11-store-adapter   │  ← THIS COMPONENT
                              │     (Layer 2)           │
                              └────────────┬────────────┘
                                           │
                                           ▼  pkcs11:host
                              ┌─────────────────────────┐
                              │  pkcs11-provider +      │
                              │  softhsm2 (or any       │
                              │  pkcs11:host export)    │
                              └─────────────────────────┘
```

For the OpenSSL side of the dispatch (`OSSL_OP_STORE` → `openssl:store/store` WIT), see [openssl-wasm/src/store_wit.c](https://github.com/tegmentum/openssl-wasm/blob/main/src/store_wit.c).

## What it does

For a URI like `pkcs11:slot-id=0;object=tls-cert;pin-value=1234`:

1. Parses the URI per RFC 7512 (subset: `token`, `slot-id`, `label`/`object`, `id`, `type`, `pin-value`).
2. Opens a session against the matching slot, logs in if a PIN was supplied (tolerates `CKR_USER_ALREADY_LOGGED_IN` when sharing a token with another adapter).
3. Runs `C_FindObjectsInit` + `C_FindObjects` with a template built from the URI selectors.
4. For each result: reads `CKA_CLASS` to decide cert vs key:
   - **`CKO_CERTIFICATE`**: reads `CKA_VALUE` → emits `store-object::cert(DER)`.
   - **`CKO_PUBLIC_KEY` / `CKO_PRIVATE_KEY`**: emits `store-object::key-reference((data-type, URI-bytes))` so OpenSSL re-enters `keymgmt.load` to materialize the EVP_PKEY.

## URI format

Supported attributes:

| Attr | Effect |
|---|---|
| `slot-id=N` | use slot N (defaults to first slot with token present) |
| `label=L` / `object=L` | filter on `CKA_LABEL` |
| `id=HEX` | filter on `CKA_ID` (hex or percent-encoded raw) |
| `type=cert\|public\|private` | narrow find to one class |
| `pin-value=PIN` | inline PIN for USER login |

Tolerated but ignored: `token`, `manufacturer`, `model`, `library-*`, `serial`, `module-*`, `pin-source`, `algorithm`. Cert chain enumeration: the loader walks all matching objects in one pass; the OpenSSL caller iterates `OSSL_STORE_load` to drain.

## Quick start

Build:
```sh
cargo build --target wasm32-wasip2 --release
```

Use in a composition: see the wac compose manifest at [python-wasm/scripts/wit-bridge-compose.wac](https://github.com/tegmentum/python-wasm/blob/main/scripts/wit-bridge-compose.wac) for the full chain (openssl-wasm + simple-provider-adapter + pkcs11-bridge + pkcs11-store-adapter + pkcs11-provider + softhsm2). The key invariant: pkcs11-store-adapter and pkcs11-bridge MUST share one `pkcs11-provider` instance (use `wac compose`, not `wac plug`, for that).

## Composition notes

| Mistake | Symptom | Fix |
|---|---|---|
| Wired via separate `wac plug` calls | `find_objects` returns 0 handles despite key being provisioned | Use `wac compose` manifest that shares one pkcs11-provider instance between bridge + store adapter |
| Forgot to handle `CKR_USER_ALREADY_LOGGED_IN` | `session_login` errors with `Unknown(256)` | Already handled in this adapter; mirror the pattern in any new pkcs11:host consumer |
| Assumed typed AttributeValue variants | `CKA_CLASS` lookup silently drops to "unrecognized" | pkcs11-provider returns CK_ULONG as raw `ByteString([n,0,0,0])`; decode with `as_u32(value)` helper |

## License

Apache-2.0.
