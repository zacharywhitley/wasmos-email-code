// @vela/identity-passkeys/pkcs11-mode — opt-in PKCS#11-shape entry
// point.
//
// The sibling `pkcs11-webauthn-adapter` (Rust wasm component,
// `wasm32-wasip2`, exports a subset of `pkcs11:host`) lets a
// browser-hosted wasm component use `navigator.credentials.{create,
// get}` as if it were a PKCS#11 token. This subpath is the JS-side
// opt-in for that stack — imported ONLY by consumers that need the
// PKCS#11 shape (rare — most consumers use the higher-level
// `@wasmos/auth` `Principal` path via the default `provider.ts`
// export).
//
// # Two identity-passkeys modes side by side
//
// | | Default (this package's `.` export) | PKCS#11-mode (this file) |
// |---|---|---|
// | Ceremony runs at | Server (axum, `webauthn-rs`) | Browser (wasm component + polyfill) |
// | Consumer shape | Any browser talking HTTP | Wasm component consuming `pkcs11:host` |
// | Cargo feature on the Rust side | (always available) | `--features pkcs11-webauthn` |
// | Additional runtime dep | none | `@wasmos/wasi-plugins` `webauthn-bridge` plugin |
//
// The two modes are SIBLING options, not alternatives — a consumer
// that wants both wires both. See
// `crates/identity-passkeys/src/pkcs11_adapter.rs` on the Rust side
// for the parallel wiring.
//
// # "Not enabled" import-time diagnostic
//
// If a consumer imports this module without also wiring the
// polyfill's `webauthn-bridge` plugin in their build, the wasm
// composition will fail at instantiate time with a cryptic
// missing-import error. This module surfaces a clearer message via
// [`assertPkcs11Enabled`] — call it at import time in the consumer's
// bootstrap so the failure is a readable exception, not an opaque
// linker-level stack trace.
//
// The `webauthn-bridge` plugin now ships in `@wasmos/wasi-plugins`
// (ported from upstream `@tegmentum/wasi-polyfill` 2026-09-23, see
// that package's `ATTRIBUTION.md`). Consumers wire it through
// `createWebauthnBridgePlugin({ rpId })` from `@wasmos/wasi-plugins`
// like the other plugin families.

/**
 * Error thrown when a consumer imports `@vela/identity-passkeys/pkcs11-mode`
 * without wiring the sibling adapter's polyfill plugin. Carries a
 * `code` for consumers writing custom error UIs.
 */
export class Pkcs11ModeNotEnabledError extends Error {
  readonly code = "PKCS11_MODE_NOT_ENABLED";
  constructor(reason: string) {
    super(
      `pkcs11-mode is not enabled in this build: ${reason}. ` +
        `See @vela/identity-passkeys README §"PKCS#11-mode (opt-in)" ` +
        `and https://github.com/tegmentum/pkcs11-webauthn-adapter for wiring.`,
    );
    this.name = "Pkcs11ModeNotEnabledError";
  }
}

/**
 * Shape a consumer's runtime supplies to prove the polyfill's
 * `webauthn-bridge` plugin is wired. Deliberately minimal — the
 * consumer's wasm-composition machinery supplies this, we only need
 * enough to detect its presence.
 */
export interface Pkcs11BridgeRuntime {
  /**
   * The polyfill's plugin name — `webauthn-bridge` — kept so a
   * consumer's tests can substitute a shim runtime by matching on
   * this field. A real runtime returns this exact string; a
   * test-only shim returns a distinguishable value.
   */
  readonly plugin: string;
  /**
   * Version of the plugin the consumer wired. Read by
   * [`assertPkcs11Enabled`] to warn on drift; not enforced.
   */
  readonly version: string;
}

/**
 * Global slot the consumer's bootstrap writes when wiring the
 * polyfill plugin. `undefined` when the plugin is not wired.
 *
 * The consumer's bootstrap typically writes this once, ideally
 * BEFORE any `import` from `@vela/identity-passkeys/pkcs11-mode`
 * resolves — a top-of-`main.ts` assignment satisfies that ordering.
 */
declare global {
  // eslint-disable-next-line @typescript-eslint/no-namespace,vars-on-top,no-var
  var __VELA_PKCS11_MODE__: Pkcs11BridgeRuntime | undefined;
}

/**
 * Assert that the polyfill's `webauthn-bridge` plugin is wired. Throws
 * a [`Pkcs11ModeNotEnabledError`] on failure with a clear diagnostic.
 *
 * Call from the consumer's bootstrap — before mounting the app — so
 * the "not enabled" failure surfaces as a readable exception rather
 * than a jco missing-import stack trace.
 *
 * Returns the runtime record when enabled so callers can chain
 * additional plugin-version checks.
 */
export function assertPkcs11Enabled(): Pkcs11BridgeRuntime {
  const rt = getBridgeRuntime();
  if (!rt) {
    throw new Pkcs11ModeNotEnabledError(
      "globalThis.__VELA_PKCS11_MODE__ is not set — wire the " +
        "`@wasmos/wasi-plugins` `webauthn-bridge` plugin before " +
        "importing @vela/identity-passkeys/pkcs11-mode",
    );
  }
  if (rt.plugin !== "webauthn-bridge") {
    throw new Pkcs11ModeNotEnabledError(
      `globalThis.__VELA_PKCS11_MODE__.plugin is "${rt.plugin}", ` +
        `expected "webauthn-bridge"`,
    );
  }
  return rt;
}

/**
 * Report whether pkcs11-mode is enabled. Non-throwing sibling to
 * [`assertPkcs11Enabled`] — useful for conditional UI (`if
 * (isPkcs11ModeEnabled()) { … }`) that gracefully degrades to the
 * default passkey-server flow.
 */
export function isPkcs11ModeEnabled(): boolean {
  const rt = getBridgeRuntime();
  return rt !== undefined && rt.plugin === "webauthn-bridge";
}

/**
 * Description of the browser-tier composition edges a consumer wires
 * to enable PKCS#11-mode. Mirrors the Rust-side
 * `identity_passkeys::pkcs11_adapter::Pkcs11WiringPlan` so both
 * halves of the adapter describe the same wiring in the same words.
 */
export interface Pkcs11WiringDescriptor {
  /** RP id both the passkey-server flow and PKCS#11-mode agree on. */
  readonly rpId: string;
  /** The `pkcs11:host` interface the plan wires. */
  readonly pkcs11HostInterface: string;
  /** The `tegmentum:webauthn-bridge/bridge` interface satisfied by the polyfill. */
  readonly webauthnBridgeInterface: string;
  /** Whether the `generate-key-pair`-triggers-register path is on. */
  readonly registerViaGenerateKeyPair: boolean;
}

/**
 * Build a plan descriptor. Pure — does not touch the DOM, does not
 * check the polyfill runtime. A downstream serializes this into a
 * build-time manifest or a runtime diagnostic panel.
 */
export function pkcs11WiringDescriptor(
  cfg: { rpId: string; registerViaGenerateKeyPair?: boolean },
): Pkcs11WiringDescriptor {
  return {
    rpId: cfg.rpId,
    pkcs11HostInterface: "pkcs11:host",
    webauthnBridgeInterface: "tegmentum:webauthn-bridge/bridge@0.1.0",
    registerViaGenerateKeyPair: cfg.registerViaGenerateKeyPair ?? false,
  };
}

// Internal read-only accessor. Wraps the `globalThis` lookup so a
// test can substitute a fresh globalThis without leaking the lookup
// idiom into every call site.
function getBridgeRuntime(): Pkcs11BridgeRuntime | undefined {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  return (globalThis as any).__VELA_PKCS11_MODE__ as
    | Pkcs11BridgeRuntime
    | undefined;
}
