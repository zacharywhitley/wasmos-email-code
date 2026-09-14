import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createHostAdapter, type HostAdapter } from "../adapter.js";
import {
  createJspiAdapter,
  isJspiAdapter,
  JspiUnavailableError,
  type JspiAdapter,
} from "./adapter.js";

// Node + happy-dom ship no real JSPI. Every test installs a mock
// `WebAssembly.Suspending` (and `WebAssembly.promising` so the
// `jspiAvailable()` probe returns true) via a manual patch that
// records which async function was wrapped. The Wasm side of the
// suspending → promising round-trip is not exercised — that lives
// in the Playwright cross-engine spec — but the JS-side wiring
// (which method got a Suspending value, whether the underlying
// adapter's invoke was called with the right arguments) is fully
// covered here.

const LOG_WORLD = "wasmos:log/log-implementer@0.1.0";

interface WATestable {
  Suspending?: unknown;
  promising?: unknown;
}

interface SuspendingMock {
  readonly __wrapped: (...args: unknown[]) => unknown;
  readonly __suspending: true;
}

let installed = false;
let suspendingCalls: Array<(...args: unknown[]) => unknown> = [];

function installJspiMock(): void {
  installed = true;
  suspendingCalls = [];
  const wa = (globalThis as { WebAssembly?: WATestable }).WebAssembly;
  if (wa === undefined) throw new Error("WebAssembly missing from test env");
  wa.Suspending = function SuspendingCtor(fn: (...args: unknown[]) => unknown): SuspendingMock {
    suspendingCalls.push(fn);
    return { __wrapped: fn, __suspending: true };
  } as unknown as WATestable["Suspending"];
  (wa.Suspending as { __mock?: boolean }).__mock = true;
  wa.promising = function promising() {} as unknown as WATestable["promising"];
  (wa.promising as { __mock?: boolean }).__mock = true;
}

function uninstallJspiMock(): void {
  installed = false;
  const wa = (globalThis as { WebAssembly?: WATestable }).WebAssembly;
  if (wa === undefined) return;
  delete wa.Suspending;
  delete wa.promising;
}

beforeEach(() => {
  installJspiMock();
});

afterEach(() => {
  if (installed) uninstallJspiMock();
  vi.restoreAllMocks();
});

describe("createJspiAdapter — construction gating", () => {
  it("throws JspiUnavailableError when Suspending is absent", () => {
    uninstallJspiMock();
    const write = (_l: string, _m: string): number => 1;
    const base = createHostAdapter({ write }, LOG_WORLD);
    expect(() => createJspiAdapter(base)).toThrow(JspiUnavailableError);
  });

  it("carries a structured .reason when Suspending is missing", () => {
    uninstallJspiMock();
    // Reinstall only promising so the reason lands on Suspending.
    const wa = (globalThis as { WebAssembly?: WATestable }).WebAssembly!;
    wa.promising = function promising() {} as unknown as WATestable["promising"];
    (wa.promising as { __mock?: boolean }).__mock = true;
    installed = true;
    const base = createHostAdapter({ write: () => {} }, LOG_WORLD);
    try {
      createJspiAdapter(base);
      throw new Error("expected throw");
    } catch (err) {
      expect(err).toBeInstanceOf(JspiUnavailableError);
      expect((err as JspiUnavailableError).reason).toMatch(/Suspending/);
    }
  });

  it("carries a structured .reason when only Suspending is present", () => {
    uninstallJspiMock();
    const wa = (globalThis as { WebAssembly?: WATestable }).WebAssembly!;
    wa.Suspending = function SuspendingCtor() {} as unknown as WATestable["Suspending"];
    (wa.Suspending as { __mock?: boolean }).__mock = true;
    installed = true;
    const base = createHostAdapter({ write: () => {} }, LOG_WORLD);
    try {
      createJspiAdapter(base);
      throw new Error("expected throw");
    } catch (err) {
      expect(err).toBeInstanceOf(JspiUnavailableError);
      expect((err as JspiUnavailableError).reason).toMatch(/promising/);
    }
  });

  it("succeeds when both constructors are present", () => {
    const base = createHostAdapter({ write: () => {} }, LOG_WORLD);
    const wrapped = createJspiAdapter(base);
    expect(wrapped.jspi).toBe(true);
    expect(wrapped.world).toBe(LOG_WORLD);
    expect(wrapped.interfaceId).toBe("wasmos:log/log@0.1.0");
  });
});

describe("createJspiAdapter — suspending-imports surface", () => {
  it("produces one Suspending-wrapped value per adapter method", () => {
    const write = vi.fn();
    const base = createHostAdapter({ write }, LOG_WORLD);
    const wrapped = createJspiAdapter(base);
    expect(Object.keys(wrapped.suspendingImports)).toEqual(["write"]);
    const value = wrapped.suspendingImports["write"] as SuspendingMock;
    expect(value.__suspending).toBe(true);
    expect(typeof value.__wrapped).toBe("function");
  });

  it("freezes the suspendingImports map", () => {
    const base = createHostAdapter({ write: () => {} }, LOG_WORLD);
    const wrapped = createJspiAdapter(base);
    expect(Object.isFrozen(wrapped.suspendingImports)).toBe(true);
  });

  it("routes the Suspending-wrapped call through the adapter's invoke", async () => {
    const write = vi.fn().mockReturnValue(42);
    const base = createHostAdapter({ write }, LOG_WORLD);
    const wrapped = createJspiAdapter(base);
    const value = wrapped.suspendingImports["write"] as SuspendingMock;
    const result = await value.__wrapped("info", "hello");
    expect(result).toBe(42);
    expect(write).toHaveBeenCalledWith("info", "hello");
  });

  it("propagates async rejections from the underlying adapter through the Suspending wrapper", async () => {
    const write = vi.fn().mockImplementation(() => {
      throw new Error("boom");
    });
    const base = createHostAdapter({ write }, LOG_WORLD);
    const wrapped = createJspiAdapter(base);
    const value = wrapped.suspendingImports["write"] as SuspendingMock;
    await expect(value.__wrapped("info", "hi")).rejects.toThrow("boom");
  });
});

describe("createJspiAdapter — invoke passthrough", () => {
  it("invoke resolves the underlying adapter's synchronous return value", async () => {
    const write = vi.fn().mockReturnValue(7);
    const base = createHostAdapter({ write }, LOG_WORLD);
    const wrapped = createJspiAdapter(base);
    await expect(wrapped.invoke("write", ["info", "sync"])).resolves.toBe(7);
    expect(write).toHaveBeenCalledWith("info", "sync");
  });

  it("invoke awaits a Promise-returning underlying adapter (worker-proxy shape)", async () => {
    // Simulate a WorkerProxy — invoke returns a Promise.
    const asyncBase: HostAdapter = Object.freeze({
      world: "test",
      interfaceId: "test",
      methods: Object.freeze({
        write: (level: string, message: string) => Promise.resolve(`${level}:${message}`),
      }),
      invoke(name: string, args: readonly unknown[]) {
        if (name !== "write") throw new Error(`unknown ${name}`);
        return Promise.resolve(`${args[0]}:${args[1]}`);
      },
    });
    const wrapped = createJspiAdapter(asyncBase);
    await expect(wrapped.invoke("write", ["warning", "async"])).resolves.toBe(
      "warning:async",
    );
  });

  it("invoke rejects when the underlying adapter's method throws", async () => {
    const base = createHostAdapter({ write: () => {} }, LOG_WORLD);
    const wrapped = createJspiAdapter(base);
    await expect(
      wrapped.invoke("write", ["not-a-level", "x"]),
    ).rejects.toThrow(/level must be one of/);
  });
});

describe("createJspiAdapter — invariants", () => {
  it("returns a frozen adapter", () => {
    const base = createHostAdapter({ write: () => {} }, LOG_WORLD);
    const wrapped = createJspiAdapter(base);
    expect(Object.isFrozen(wrapped)).toBe(true);
  });

  it("does not mutate the underlying HostAdapter", () => {
    const base = createHostAdapter({ write: () => {} }, LOG_WORLD);
    const before = Object.keys(base.methods).slice();
    createJspiAdapter(base);
    expect(Object.keys(base.methods)).toEqual(before);
  });

  it("wrapping the same HostAdapter twice yields independent facades", () => {
    const base = createHostAdapter({ write: () => {} }, LOG_WORLD);
    const a = createJspiAdapter(base);
    const b = createJspiAdapter(base);
    expect(a).not.toBe(b);
    expect(a.suspendingImports["write"]).not.toBe(b.suspendingImports["write"]);
    // But the underlying adapter's method identity is shared.
    expect(a.methods["write"]).toBe(b.methods["write"]);
  });
});

describe("isJspiAdapter", () => {
  it("returns true for a JspiAdapter", () => {
    const base = createHostAdapter({ write: () => {} }, LOG_WORLD);
    const wrapped = createJspiAdapter(base);
    expect(isJspiAdapter(wrapped)).toBe(true);
  });

  it("returns false for a plain HostAdapter", () => {
    const base = createHostAdapter({ write: () => {} }, LOG_WORLD);
    expect(isJspiAdapter(base as HostAdapter | JspiAdapter)).toBe(false);
  });
});
