import { describe, expect, it, vi } from "vitest";
import { pathToFileURL } from "node:url";
import { resolve as resolvePath } from "node:path";
import { makeStubDriver } from "../dispatch.js";

// 12-counter-resource fixture: a guest-exported resource `counter`
// with constructor + increment + value methods. Verifies the
// emitter-inlined handle table + wrapper class play nicely with the
// bridge's stub driver, and that a full attach → method → drop
// lifecycle drives the right export names in the right order.

const FIXTURE = pathToFileURL(
  resolvePath(__dirname, "fixtures/counter-resource.runtime-guest.mjs"),
).href;

interface CounterModule {
  bindRuntimeGuest: (
    driver: unknown,
    instanceHandle: number,
  ) => {
    "local:demo/counters": {
      Counter: typeof CounterClass;
    };
  };
  Counter: typeof CounterClass;
  encodeFrame: (values: unknown[]) => Uint8Array;
  decodeFrame: (bytes: Uint8Array) => unknown[];
}

interface CounterClass {
  new (driver: unknown, instanceHandle: number, handle: number, opts?: { owned?: boolean }): CounterInstance;
  attach(driver: unknown, instanceHandle: number, initial: number): CounterInstance;
}

interface CounterInstance {
  readonly __handle: number;
  readonly __disposed: boolean;
  increment(): void;
  value(): number;
  drop(): void;
  [Symbol.dispose](): void;
}

describe("integration: counter-resource fixture (12-counter-resource)", () => {
  it("bindRuntimeGuest hoists the resource class under its interface key", async () => {
    const mod = (await import(FIXTURE)) as CounterModule;
    const driver = makeStubDriver();
    const api = mod.bindRuntimeGuest(driver, 42);
    expect(api["local:demo/counters"]?.Counter).toBe(mod.Counter);
    expect(typeof mod.Counter.attach).toBe("function");
  });

  it("Counter.attach → method calls drive the right export names in order", async () => {
    const mod = (await import(FIXTURE)) as CounterModule;
    const { Counter, encodeFrame, decodeFrame } = mod;

    const driver = makeStubDriver();
    // Simulated guest: constructor returns own<counter> handle 17;
    // value() returns u32 42; increment() returns nothing.
    driver.onExport(
      "local:demo/counters#[constructor]counter",
      () => encodeFrame([{ tag: "own", handle: 17 }]),
    );
    driver.onExport(
      "local:demo/counters#[method]counter.value",
      () => encodeFrame([{ tag: "u32", val: 42 }]),
    );
    driver.onExport(
      "local:demo/counters#[method]counter.increment",
      () => encodeFrame([]),
    );

    const counter = Counter.attach(driver, 999, 5);
    expect(counter.__handle).toBe(17);
    expect(counter.__disposed).toBe(false);

    counter.increment();
    expect(counter.value()).toBe(42);

    const callSites = driver.exportCalls.map((c) => c.exportName);
    expect(callSites).toEqual([
      "local:demo/counters#[constructor]counter",
      "local:demo/counters#[method]counter.increment",
      "local:demo/counters#[method]counter.value",
    ]);

    // The constructor was called with an encoded u32(5) argument
    // frame; the emitter's frame envelope is [u32 total][u32 count]
    // then per-value payloads.
    const attachCall = driver.exportCalls[0]!.argFrame;
    const decoded = decodeFrame(attachCall);
    expect(decoded).toEqual([{ tag: "u32", val: 5 }]);
  });

  it("dispose fires [resource-drop] on the driver when opts.owned is true", async () => {
    const mod = (await import(FIXTURE)) as CounterModule;
    const { Counter, encodeFrame, decodeFrame } = mod;

    const driver = makeStubDriver();
    driver.onExport(
      "local:demo/counters#[resource-drop]counter",
      () => encodeFrame([]),
    );

    // The v0.1 W1a `attach` static does not forward opts, so we
    // exercise the owned path via the direct constructor (which
    // consumers reach for when they mint a resource from an
    // already-known guest handle — the typical import-side path).
    const counter = new Counter(driver, 999, 42, { owned: true });
    counter[Symbol.dispose]();
    expect(counter.__disposed).toBe(true);

    // Second dispose is a no-op (matches the emitter's guard).
    counter[Symbol.dispose]();

    expect(driver.exportCalls.map((c) => c.exportName)).toEqual([
      "local:demo/counters#[resource-drop]counter",
    ]);
    expect(decodeFrame(driver.exportCalls[0]!.argFrame)).toEqual([
      { tag: "own", handle: 42 },
    ]);
  });

  it("dispose is defensive and swallows router errors during resource-drop", async () => {
    const mod = (await import(FIXTURE)) as CounterModule;
    const { Counter } = mod;

    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});

    const driver = makeStubDriver();
    driver.onExport(
      "local:demo/counters#[resource-drop]counter",
      () => {
        throw new Error("simulated guest drop error");
      },
    );

    const counter = new Counter(driver, 999, 3, { owned: true });
    // Should not throw — the emitter guards dispose with a try/catch
    // and logs a warning so a wobbly guest can't crash the caller.
    expect(() => counter[Symbol.dispose]()).not.toThrow();
    expect(counter.__disposed).toBe(true);
    expect(warn).toHaveBeenCalledOnce();
    warn.mockRestore();
  });

  it("dispose is a no-op when owned=false (attach's default surface path)", async () => {
    const mod = (await import(FIXTURE)) as CounterModule;
    const { Counter, encodeFrame } = mod;

    const driver = makeStubDriver();
    driver.onExport(
      "local:demo/counters#[constructor]counter",
      () => encodeFrame([{ tag: "own", handle: 5 }]),
    );

    const counter = Counter.attach(driver, 999, 0);
    counter[Symbol.dispose]();
    // No [resource-drop] call — attach()-returned counters are
    // treated as borrowed under the v0.1 emitter (see fixture note).
    expect(
      driver.exportCalls.some((c) => c.exportName.includes("resource-drop")),
    ).toBe(false);
  });
});
