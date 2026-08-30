import { describe, expect, it } from "vitest";
import { pathToFileURL } from "node:url";
import { resolve as resolvePath } from "node:path";
import { buildImportBindings, makeStubDriver } from "../dispatch.js";

// 20-import-iface fixture: `world w { import counter; export tick }`
// where `interface counter { bump: func(by: u32) -> u32; get: func()
// -> u32 }`. Verifies the full host-provider path — the emitter's
// registerHostProviders wires a router that dispatches by funcIdx
// through a plain JS impls object, matching the shape buildWasiImpls
// produces from wasi-polyfill plugin outputs.

const FIXTURE = pathToFileURL(
  resolvePath(__dirname, "fixtures/import-iface.runtime-guest.mjs"),
).href;

interface ImportIfaceModule {
  bindRuntimeGuest: (
    driver: unknown,
    instanceHandle: number,
  ) => { tick(): number };
  registerHostProviders: (
    driver: unknown,
    impls: Record<string, Record<string, (...args: unknown[]) => unknown>>,
  ) => Record<string, number>;
  encodeFrame: (values: unknown[]) => Uint8Array;
  decodeFrame: (bytes: Uint8Array) => unknown[];
}

describe("integration: import-iface fixture (20-import-iface)", () => {
  it("registerHostProviders returns a { iface: providerHandle } map for every imported interface", async () => {
    const { registerHostProviders } = (await import(FIXTURE)) as ImportIfaceModule;
    const driver = makeStubDriver();

    const impls = {
      "local:demo/counter": {
        bump: (by: number) => by + 100,
        get: () => 7,
      },
    };
    const handles = registerHostProviders(driver, impls);
    expect(Object.keys(handles)).toEqual(["local:demo/counter"]);

    const providerHandle = handles["local:demo/counter"]!;
    expect(driver.registeredProviders).toEqual([
      { interfaceName: "local:demo/counter", funcCount: 2, handle: providerHandle },
    ]);
    expect(driver.routers.has(providerHandle)).toBe(true);
  });

  it("router dispatches by funcIdx into the impls object with decoded JS args", async () => {
    const {
      registerHostProviders,
      encodeFrame,
      decodeFrame,
    } = (await import(FIXTURE)) as ImportIfaceModule;

    const driver = makeStubDriver();
    const impls = {
      "local:demo/counter": {
        bump: (by: number) => by + 100, // funcIdx 0
        get: () => 7, // funcIdx 1
      },
    };
    const handles = registerHostProviders(driver, impls);
    const router = driver.routers.get(handles["local:demo/counter"]!)!;

    const bumpFrame = encodeFrame([{ tag: "u32", val: 3 }]);
    const bumpResult = await router(0, bumpFrame);
    expect(decodeFrame(bumpResult)).toEqual([{ tag: "u32", val: 103 }]);

    const getResult = await router(1, encodeFrame([]));
    expect(decodeFrame(getResult)).toEqual([{ tag: "u32", val: 7 }]);
  });

  it("unknown funcIdx surfaces a targeted throw from the router", async () => {
    const { registerHostProviders, encodeFrame } = (await import(
      FIXTURE
    )) as ImportIfaceModule;

    const driver = makeStubDriver();
    const handles = registerHostProviders(driver, {
      "local:demo/counter": { bump: () => 0, get: () => 0 },
    });
    const router = driver.routers.get(handles["local:demo/counter"]!)!;

    expect(() => router(99, encodeFrame([]))).toThrow(/unknown funcIdx 99/);
  });

  it("buildImportBindings flattens the handle map for instantiateWithImports", async () => {
    const { registerHostProviders } = (await import(FIXTURE)) as ImportIfaceModule;
    const driver = makeStubDriver();
    const handles = registerHostProviders(driver, {
      "local:demo/counter": { bump: () => 0, get: () => 0 },
    });

    const bindings = buildImportBindings(handles);
    expect(bindings).toEqual([
      { interfaceName: "local:demo/counter", providerHandle: handles["local:demo/counter"] },
    ]);
  });
});
