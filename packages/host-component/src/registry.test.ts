import { describe, expect, it } from "vitest";
import {
  DuplicateRegistrationError,
  HostComponentRegistry,
} from "./registry.js";
import type { ComponentImplementation } from "./types.js";

function makeHostImpl(world: string): ComponentImplementation {
  return { kind: "host", module: {}, world };
}

describe("HostComponentRegistry — register + lookup", () => {
  it("registers a host implementation and looks it up by interface id", () => {
    const registry = new HostComponentRegistry();
    const impl = makeHostImpl("wasmos:log/log-implementer@0.1.0");
    const handle = registry.register(impl, "wasmos:log/log@0.1.0");
    expect(handle.interfaceId).toBe("wasmos:log/log@0.1.0");
    expect(registry.lookup("wasmos:log/log@0.1.0")).toBe(impl);
    expect(registry.size).toBe(1);
  });

  it("returns undefined for an unregistered interface", () => {
    const registry = new HostComponentRegistry();
    expect(registry.lookup("wasmos:log/log@0.1.0")).toBeUndefined();
  });

  it("supports multi-interface registration in one call", () => {
    const registry = new HostComponentRegistry();
    const impl = makeHostImpl("wasmos:log/log-implementer@0.1.0");
    registry.register(impl, [
      "wasmos:log/log@0.1.0",
      "wasmos:log/log@0.2.0",
    ]);
    expect(registry.lookup("wasmos:log/log@0.1.0")).toBe(impl);
    expect(registry.lookup("wasmos:log/log@0.2.0")).toBe(impl);
    expect(registry.size).toBe(2);
  });

  it("rejects an empty interface-id list", () => {
    const registry = new HostComponentRegistry();
    expect(() =>
      registry.register(makeHostImpl("w"), [] as unknown as string[]),
    ).toThrow(/non-empty/);
  });
});

describe("HostComponentRegistry — duplicate registration", () => {
  it("throws DuplicateRegistrationError on collision", () => {
    const registry = new HostComponentRegistry();
    const a = makeHostImpl("wasmos:log/log-implementer@0.1.0");
    const b = makeHostImpl("wasmos:log/log-implementer@0.1.0");
    registry.register(a, "wasmos:log/log@0.1.0");
    expect(() => registry.register(b, "wasmos:log/log@0.1.0")).toThrow(
      DuplicateRegistrationError,
    );
  });

  it("rolls back a multi-interface registration when one entry collides", () => {
    const registry = new HostComponentRegistry();
    const first = makeHostImpl("wasmos:log/log-implementer@0.1.0");
    const second = makeHostImpl("wasmos:log/log-implementer@0.1.0");
    registry.register(first, "wasmos:log/log@0.1.0");
    try {
      registry.register(second, [
        "wasmos:log/log@0.2.0",
        "wasmos:log/log@0.1.0", // collides
      ]);
      throw new Error("expected throw");
    } catch (err) {
      expect(err).toBeInstanceOf(DuplicateRegistrationError);
    }
    // First registration untouched; second registration's 0.2.0
    // entry was rolled back rather than left dangling.
    expect(registry.lookup("wasmos:log/log@0.1.0")).toBe(first);
    expect(registry.lookup("wasmos:log/log@0.2.0")).toBeUndefined();
  });
});

describe("HostComponentRegistry — unregister", () => {
  it("removes an implementation via the returned handle", () => {
    const registry = new HostComponentRegistry();
    const handle = registry.register(
      makeHostImpl("wasmos:log/log-implementer@0.1.0"),
      "wasmos:log/log@0.1.0",
    );
    handle.unregister();
    expect(registry.lookup("wasmos:log/log@0.1.0")).toBeUndefined();
    expect(registry.size).toBe(0);
  });

  it("handle.unregister is idempotent", () => {
    const registry = new HostComponentRegistry();
    const handle = registry.register(
      makeHostImpl("wasmos:log/log-implementer@0.1.0"),
      "wasmos:log/log@0.1.0",
    );
    handle.unregister();
    // A second unregister call is a no-op, not an error.
    expect(() => handle.unregister()).not.toThrow();
  });

  it("handle.unregister does not clobber a replacement registration", () => {
    const registry = new HostComponentRegistry();
    const first = makeHostImpl("wasmos:log/log-implementer@0.1.0");
    const handle = registry.register(first, "wasmos:log/log@0.1.0");
    handle.unregister();
    const replacement = makeHostImpl("wasmos:log/log-implementer@0.1.0");
    registry.register(replacement, "wasmos:log/log@0.1.0");
    // Calling the OLD handle's unregister again must not remove the
    // NEW registration — the handle captures identity, not just key.
    handle.unregister();
    expect(registry.lookup("wasmos:log/log@0.1.0")).toBe(replacement);
  });

  it("unregister(interfaceId) returns true / false based on presence", () => {
    const registry = new HostComponentRegistry();
    registry.register(
      makeHostImpl("wasmos:log/log-implementer@0.1.0"),
      "wasmos:log/log@0.1.0",
    );
    expect(registry.unregister("wasmos:log/log@0.1.0")).toBe(true);
    expect(registry.unregister("wasmos:log/log@0.1.0")).toBe(false);
  });
});

describe("HostComponentRegistry — enumeration", () => {
  it("lists every registered interface id in insertion order", () => {
    const registry = new HostComponentRegistry();
    registry.register(makeHostImpl("w-a"), "wasmos:a/a@0.1.0");
    registry.register(makeHostImpl("w-b"), "wasmos:b/b@0.1.0");
    expect(registry.interfaces()).toEqual([
      "wasmos:a/a@0.1.0",
      "wasmos:b/b@0.1.0",
    ]);
  });

  it("accepts a wasm ComponentImplementation variant", () => {
    const registry = new HostComponentRegistry();
    const wasm: ComponentImplementation = {
      kind: "wasm",
      artifact: new Uint8Array([0x00, 0x61, 0x73, 0x6d]),
      world: "wasmos:log/log-implementer@0.1.0",
    };
    registry.register(wasm, "wasmos:log/log@0.1.0");
    const looked = registry.lookup("wasmos:log/log@0.1.0");
    expect(looked?.kind).toBe("wasm");
  });
});
