# @vela/identity-passkeys

Vela's WebAuthn/passkey `IdentityProvider` — the JS half of the
`@vela/identity-passkeys` adapter. The Rust half lives at
[`crates/identity-passkeys`](../../crates/identity-passkeys/README.md).
Both halves ship per [D-015](../../docs/decisions.md#d-015) and
PLAN.md §14.4.B.

The default `.` export commentary lives in `src/provider.ts`; this
README covers the two modes a consumer picks between.

## Two modes side by side

| | **Default** (this package's `.` export) | **PKCS#11-mode** (`./pkcs11-mode` subpath) |
|---|---|---|
| Ceremony runs at | Server (axum, `webauthn-rs`) | Browser (wasm component + polyfill) |
| Consumer shape | Any browser talking HTTP | Wasm component consuming `pkcs11:host` |
| Cargo feature on the Rust side | *(always available)* | `--features pkcs11-webauthn` |
| Additional runtime dep | none | `@tegmentum/wasi-polyfill` `webauthn-bridge` plugin |
| Sibling checkout required (Rust) | `passkey-server` | + `pkcs11-webauthn-adapter` |
| Public entry point | `createPasskeyProvider(...)` | `assertPkcs11Enabled()`, `pkcs11WiringDescriptor(...)` |
| Shipped | 2026-08-06 (PR 4) | 2026-08-08 (opt-in subpath) |

The two are SIBLING options, not alternatives — a consumer that
wants both wires both.

## Default — `createPasskeyProvider`

Always available. Zero opt-in.

```ts
import { createPasskeyProvider } from "@vela/identity-passkeys";
import { installAuth } from "@wasmos/auth";

installAuth({
  provider: createPasskeyProvider({
    rpId: "example.com",
    // mountPath, fetch, credentials all optional.
  }),
});
```

`register` runs the two-step WebAuthn enrol against
`/identity/passkeys/register/{begin,finish}`; `authenticate` runs
the assertion against `/identity/passkeys/assert/{begin,finish}`
and returns a `Principal` that matches the shape the Rust-side
`crate::mapping::project_principal` produces for the same session.

See `src/provider.ts` for the doc-comment covering the ceremony
split, the projection contract, and the D-015 promise the two
halves make in lockstep.

## PKCS#11-mode (opt-in)

Enabled by importing `@vela/identity-passkeys/pkcs11-mode` and
wiring the `@tegmentum/wasi-polyfill` `webauthn-bridge` plugin into
the consumer's browser bundle. Rare — most consumers don't need
it. Meaningful only for wasm components that consume the
`pkcs11:host` WIT interface (typically because they depend on
`openssl-provider-wit`).

### Prerequisites

- Rust side of the adapter built with `--features pkcs11-webauthn`
  (see the [Rust README](../../crates/identity-passkeys/README.md)).
- Sibling checkout of the `pkcs11-webauthn-adapter` wasm component.
- `@tegmentum/wasi-polyfill` installed and its `webauthn-bridge`
  plugin wired into your bundle. The plugin exposes a global
  runtime record at `globalThis.__VELA_PKCS11_MODE__`.

### The opt-in entry point

The subpath surfaces three symbols:

```ts
import {
  assertPkcs11Enabled,        // Throws if the polyfill is not wired.
  isPkcs11ModeEnabled,        // Non-throwing feature-detect.
  pkcs11WiringDescriptor,     // Pure data-structure of the wiring.
  Pkcs11ModeNotEnabledError,  // The error class thrown by assertPkcs11Enabled.
} from "@vela/identity-passkeys/pkcs11-mode";
```

### Bootstrap recipe

```ts
// main.ts — top of file, before any app-mount code runs.
import { assertPkcs11Enabled, pkcs11WiringDescriptor } from
  "@vela/identity-passkeys/pkcs11-mode";

// The @tegmentum/wasi-polyfill `webauthn-bridge` plugin's
// installer runs before this file loads (via a bundler entry
// point / a `<script>` tag / etc). Once installed, the plugin
// exposes:
//   globalThis.__VELA_PKCS11_MODE__ = { plugin: "webauthn-bridge", version: "0.1.0" };

// Fail loudly if the polyfill is missing — better than a cryptic
// jco missing-import trace at first PKCS#11 call.
assertPkcs11Enabled();

const wiring = pkcs11WiringDescriptor({
  rpId: "example.com",
  registerViaGenerateKeyPair: false,
});
console.log("pkcs11-mode wiring:", wiring);
```

### "Not enabled" diagnostic

If the polyfill plugin is not wired, `assertPkcs11Enabled()` throws
`Pkcs11ModeNotEnabledError` with:

- `code === "PKCS11_MODE_NOT_ENABLED"` — stable branch key for
  consumer error UIs.
- A `message` naming the missing runtime and pointing at this
  README + the upstream `pkcs11-webauthn-adapter` repo.

Consumers that want to degrade to the default flow instead call
`isPkcs11ModeEnabled()` and skip the `pkcs11-mode` path:

```ts
if (isPkcs11ModeEnabled()) {
  // wire the PKCS#11-consuming wasm component
} else {
  // fall back to the default passkey-server flow
}
```

### Registration UX

The sibling adapter's `generate-key-pair` can either be silent
(recommended) or trigger a WebAuthn registration prompt. Set the
descriptor's `registerViaGenerateKeyPair` accordingly. See the
[sibling adapter README](https://github.com/tegmentum/pkcs11-webauthn-adapter)
§"Registration UX" for the full trade-off.

## Why an opt-in subpath, not the default

Per D-015 §"Provider adapters ship as separate packages", each
provider is its own landing. The PKCS#11-mode wiring is niche and
requires the polyfill plugin — it doesn't belong on the default
import path. The subpath keeps zero impact on consumers who don't
import it and a clear opt-in for the ones that do.

## Tests

- `pnpm -F @vela/identity-passkeys test` — 23 tests: 16 baseline
  (`encoding.ts` + `provider.ts`) + 7 for the pkcs11-mode subpath
  (mocked `globalThis.__VELA_PKCS11_MODE__`; no wasm-instantiate
  step, no browser dependency).

## References

- [D-015](../../docs/decisions.md#d-015) — Authentication,
  authorization, and capability model as first-class Vela
  architecture.
- [PLAN.md §14.4.B](../../PLAN.md) — Four-provider identity landing.
- [Rust identity-passkeys README](../../crates/identity-passkeys/README.md)
  — the parallel two-modes documentation for the Rust half.
- [`pkcs11-webauthn-adapter`](https://github.com/tegmentum/pkcs11-webauthn-adapter)
  — the sibling wasm component the PKCS#11-mode subpath wires.
