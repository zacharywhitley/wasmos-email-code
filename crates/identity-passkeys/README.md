# identity-passkeys

Vela adapter that projects the sibling
[`passkey-server`](../../../passkey-server/README.md) crate's WebAuthn
ceremony surface onto the `wasmos:auth/identity` WIT interface. Ships
as one of the four Phase-1 identity provider crates alongside
`identity-local`, `identity-oidc`, and `identity-enterprise-sso` per
[D-015](../../docs/decisions.md#d-015) and PLAN.md §14.4.B.

The crate root docstring in `src/lib.rs` covers the reconciliation
this adapter performs — this README covers the two modes a consumer
picks between.

## Two modes side by side

| | **Default** (passkey-server) | **PKCS#11-mode** (opt-in) |
|---|---|---|
| Cargo feature | *(always available)* | `--features pkcs11-webauthn` |
| Where the ceremony runs | Server-side (`axum` + `webauthn-rs`) | Browser (wasm component + `navigator.credentials.*`) |
| Consumer shape | Any browser talking HTTP | Wasm component consuming `pkcs11:host` |
| Sibling checkout required | `passkey-server` at `../../../passkey-server/` | + `pkcs11-webauthn-adapter` at `../../../pkcs11-webauthn-adapter/` |
| Session store | `wasmos_auth::SessionStore` via `SessionBridgeStore` | *(per-op assertion; no server session)* |
| Public surface | `PasskeyAdapter`, `install_passkeys` | `pkcs11_adapter::{Pkcs11ModeConfig, Pkcs11WiringPlan, …}` |
| Shipped | 2026-08-06 (PR 4) | 2026-08-08 (opt-in flag) |

The two are SIBLING options, not alternatives. A deployment that
ships both (a browser signing in via `passkey-server` AND a wasm
workload signing per-op via the PKCS#11 adapter) wires both; they
share the same authenticator and produce compatible signatures over
the same public key.

## Default mode — `passkey-server`

Always available. Zero opt-in.

```rust
use identity_passkeys::{install_passkeys, PasskeyAdapter, PasskeyAdapterConfig};
use passkey_server::PasskeyConfig;
use std::sync::Arc;
use wasmos_auth::session::MemorySessionStore;

let cfg = PasskeyAdapterConfig {
    passkey: PasskeyConfig::new("example.com", "https://example.com", "Example", 3_600),
    session_store: Arc::new(MemorySessionStore::default()),
};
let adapter = PasskeyAdapter::build(cfg).expect("build");
let router = install_passkeys(axum::Router::new()).with_state(adapter.state.clone());
```

Mount `router` on your axum app; the four passkey ceremony routes
land at `/identity/passkeys/{register,assert}/{begin,finish}`.

See `examples/auth_passkeys_server.rs` for the end-to-end wiring —
`require!`-gated routes, cookie bridge middleware, revocation hook.

## PKCS#11-mode (opt-in)

Enabled via the `pkcs11-webauthn` Cargo feature. Rare — most
consumers don't need it. Meaningful only for wasm components that
depend on the `pkcs11:host` interface (typically because they consume
`openssl-provider-wit` and would otherwise need `pkcs11-provider +
softhsm` or `pkcs11-gateway-adapter + ws-gateway-server`).

### What you get

An additional module `identity_passkeys::pkcs11_adapter` that
documents and helps wire the browser-tier composition path:

```text
  pkcs11-bridge / pkcs11-store-adapter   (Layer 2-3, unchanged)
    ↓ pkcs11:host
  pkcs11-webauthn-adapter                (Layer 4, sibling wasm component)
    ↓ tegmentum:webauthn-bridge
  @tegmentum/wasi-polyfill webauthn-bridge plugin
    ↓
  navigator.credentials.{create, get}
    ↓
  YubiKey / Touch ID / Windows Hello / Android Biometric / …
```

### Prerequisites

- A sibling checkout of
  [`pkcs11-webauthn-adapter`](../../../pkcs11-webauthn-adapter/README.md)
  at the sibling path (`../../../pkcs11-webauthn-adapter/` from this
  crate directory — mirrors the passkey-server sibling-checkout
  convention). Build fails at compile time with a clear "no such
  file" error naming the sibling path if the checkout is missing.
- A `wasm32-wasip2` toolchain for building the sibling adapter
  itself (the sibling's own README covers this).
- The `@tegmentum/wasi-polyfill` `webauthn-bridge` plugin wired into
  the consumer's browser bundle; see
  [`packages/identity-passkeys/README.md`](../../packages/identity-passkeys/README.md)
  §"PKCS#11-mode" for the JS-side wiring.

### Enabling

```sh
cargo build -p identity-passkeys --features pkcs11-webauthn
cargo test  -p identity-passkeys --features pkcs11-webauthn
```

### Using the wiring helpers

```rust
#[cfg(feature = "pkcs11-webauthn")]
use identity_passkeys::pkcs11_adapter::{Pkcs11ModeConfig, Pkcs11WiringPlan};

#[cfg(feature = "pkcs11-webauthn")]
fn plan() -> Pkcs11WiringPlan {
    let cfg = Pkcs11ModeConfig {
        rp_id: "example.com".to_owned(),
        consumer_component: "target/wasm32-wasip2/release/my_workload.wasm".to_owned(),
        adapter_wasm_path:
            "../pkcs11-webauthn-adapter/target/wasm32-wasip2/release/pkcs11_webauthn_adapter.wasm"
                .to_owned(),
        allow_register_via_generate_key_pair: false,
    };
    Pkcs11WiringPlan::for_config(&cfg)
}
```

The plan is a data structure a build pipeline serializes / diffs /
tests. `plan.wac_command` is the shell command your `justfile` runs
to produce the composed wasm artefact. A production deployment
typically also calls `pkcs11_adapter::validate_sibling_wit()` at
startup to fail loudly if the sibling and this crate drift out of
sync.

### Registration UX

The sibling adapter supports two paths for enrolling a WebAuthn
credential (see its README for the full rationale):

1. **Out-of-band registration (recommended).** Run a separate
   registration flow (`passkey-server`'s `register/{begin,finish}`
   routes are the natural choice) to enroll the credential. Set
   `Pkcs11ModeConfig::allow_register_via_generate_key_pair = false`
   (the default).
2. **`generate-key-pair` triggers WebAuthn register.** PKCS#11-native
   but surprising — a `C_GenerateKeyPair` call pops the authenticator
   UI. Set the config field to `true` if that shape is desired.

Path 1 is the safer default: the WebAuthn UI prompt only fires
during an explicit registration flow, not on every PKCS#11
`generate-key-pair` call from a wasm workload.

### Why an opt-in feature, not a first-class mode

Per D-015 §"Provider adapters ship as separate packages", each
provider is its own landing. The PKCS#11-mode wiring is niche
(meaningful only for wasm components that already depend on
`openssl-provider-wit`) and requires an additional sibling checkout
plus a browser polyfill plugin — it doesn't belong in the mainline
opt-out path. The feature flag keeps zero impact on consumers who
don't opt in and a clear compile-time error when they do without
the prerequisites.

## Tests

- `cargo test -p identity-passkeys --no-default-features` — 17 tests
  covering the mainline `PasskeyAdapter`, `SessionBridgeStore`, and
  projection surface.
- `cargo test -p identity-passkeys --features pkcs11-webauthn` — 26
  tests: the 17 baseline tests plus 9 opt-in-module tests
  (`Pkcs11WiringPlan` shape, sibling WIT probe,
  `validate_sibling_wit`).

The opt-in tests are skipped from the baseline run so CI without the
sibling checkout is not gated on the sibling being present.

## References

- [D-015](../../docs/decisions.md#d-015) — Authentication,
  authorization, and capability model as first-class Vela
  architecture. Passkey provider is one of four Phase-1 landings.
- [PLAN.md §14.4.B](../../PLAN.md) — The four-provider identity
  landing; PR 4 checkpoint covers the passkey-server side and the
  opt-in-flag follow-up covers this PKCS#11-mode wiring.
- [`passkey-server`](../../../passkey-server/README.md) — the
  server-side ceremony implementation this adapter wraps.
- [`pkcs11-webauthn-adapter`](../../../pkcs11-webauthn-adapter/README.md) —
  the sibling wasm component the PKCS#11-mode feature wires.
