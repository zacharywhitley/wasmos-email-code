import { afterEach, beforeEach, describe, expect, it } from "vitest";
import {
  Pkcs11ModeNotEnabledError,
  assertPkcs11Enabled,
  isPkcs11ModeEnabled,
  pkcs11WiringDescriptor,
} from "./pkcs11-mode.js";

// ---------------------------------------------------------------------
// Isolation
// ---------------------------------------------------------------------
//
// `assertPkcs11Enabled` reads `globalThis.__VELA_PKCS11_MODE__`. Every
// test starts with the slot cleared so the "not enabled" path is the
// default and the "enabled" path is opt-in per test.
// ---------------------------------------------------------------------

beforeEach(() => {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  (globalThis as any).__VELA_PKCS11_MODE__ = undefined;
});
afterEach(() => {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  (globalThis as any).__VELA_PKCS11_MODE__ = undefined;
});

describe("pkcs11-mode", () => {
  it("throws Pkcs11ModeNotEnabledError when the polyfill runtime is absent", () => {
    // The failure surface consumers hit when they import
    // /pkcs11-mode without wiring the polyfill plugin. Assert on
    // the error CLASS + `code` so consumer error UIs can branch
    // stably.
    let caught: unknown;
    try {
      assertPkcs11Enabled();
    } catch (e) {
      caught = e;
    }
    expect(caught).toBeInstanceOf(Pkcs11ModeNotEnabledError);
    const err = caught as Pkcs11ModeNotEnabledError;
    expect(err.code).toBe("PKCS11_MODE_NOT_ENABLED");
    expect(err.message).toMatch(/webauthn-bridge/);
    // The message must point the reader at the README and the
    // upstream repo so a stack trace is self-diagnosing.
    expect(err.message).toMatch(/README/);
  });

  it("throws when the runtime is set but names the wrong plugin", () => {
    // A common footgun: consumer wires SOME polyfill plugin but not
    // the one this subpath needs. Fail loud, not silently.
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).__VELA_PKCS11_MODE__ = {
      plugin: "some-other-plugin",
      version: "0.1.0",
    };
    expect(() => assertPkcs11Enabled()).toThrow(Pkcs11ModeNotEnabledError);
    try {
      assertPkcs11Enabled();
    } catch (e) {
      expect((e as Error).message).toMatch(/some-other-plugin/);
    }
  });

  it("returns the runtime record when the polyfill plugin is wired", () => {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).__VELA_PKCS11_MODE__ = {
      plugin: "webauthn-bridge",
      version: "0.1.0",
    };
    const rt = assertPkcs11Enabled();
    expect(rt.plugin).toBe("webauthn-bridge");
    expect(rt.version).toBe("0.1.0");
  });

  it("isPkcs11ModeEnabled returns false without the runtime and true with it", () => {
    expect(isPkcs11ModeEnabled()).toBe(false);
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).__VELA_PKCS11_MODE__ = {
      plugin: "webauthn-bridge",
      version: "0.1.0",
    };
    expect(isPkcs11ModeEnabled()).toBe(true);
  });

  it("isPkcs11ModeEnabled rejects a runtime that names a different plugin", () => {
    // eslint-disable-next-line @typescript-eslint/no-explicit-any
    (globalThis as any).__VELA_PKCS11_MODE__ = {
      plugin: "webauthn-bridge-mock",
      version: "0.1.0",
    };
    // Test-only shims are expected to use a distinct plugin string
    // (see the interface's `plugin` docstring); isPkcs11ModeEnabled
    // returns false so production code never mistakes a shim for a
    // real runtime.
    expect(isPkcs11ModeEnabled()).toBe(false);
  });

  it("pkcs11WiringDescriptor names the stable interface edges", () => {
    // Regression barrier against sibling drift; the wire strings
    // MUST match the Rust-side Pkcs11WiringPlan on the identity-
    // passkeys crate (see the crate's pkcs11_adapter::Pkcs11WiringPlan
    // tests for the parallel assertion).
    const d = pkcs11WiringDescriptor({ rpId: "example.com" });
    expect(d.rpId).toBe("example.com");
    expect(d.pkcs11HostInterface).toBe("pkcs11:host");
    expect(d.webauthnBridgeInterface).toBe(
      "tegmentum:webauthn-bridge/bridge@0.1.0",
    );
    expect(d.registerViaGenerateKeyPair).toBe(false);
  });

  it("pkcs11WiringDescriptor propagates the register flag when set", () => {
    const d = pkcs11WiringDescriptor({
      rpId: "example.com",
      registerViaGenerateKeyPair: true,
    });
    expect(d.registerViaGenerateKeyPair).toBe(true);
  });
});
