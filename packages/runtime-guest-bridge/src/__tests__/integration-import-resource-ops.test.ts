import { describe, expect, it } from "vitest";
import { pathToFileURL } from "node:url";
import { resolve as resolvePath } from "node:path";
import { buildImportBindings, makeStubDriver } from "../dispatch.js";
import { createHandleTable } from "../handle-table.js";

// 35-import-resource-ops fixture: an imported `store` interface with
// two freestanding funcs plus a `bucket` resource carrying a
// constructor, two methods, and a static. The emitter's router must
// dispatch every one of the six slots — the wire ordering follows
// wit-parser's IndexMap insertion order (WIT-source order), matching
// the runtime-guest's `resolve_interface_func_slot` walker.
//
// This test guards the concrete Blocker-2 shape: any wasip2 workload
// whose imports include a resource whose methods the guest lowers
// through a canon-lower (`wasi:io/streams`'s `input-stream.read`
// being the driving case) needs this dispatch to route without the
// v0.1 "unknown funcIdx" trap.

const FIXTURE = pathToFileURL(
  resolvePath(__dirname, "fixtures/import-resource-ops.runtime-guest.mjs"),
).href;

interface ImportResourceOpsModule {
  bindRuntimeGuest: (
    driver: unknown,
    instanceHandle: number,
  ) => { bounce(x: number): number };
  registerHostProviders: (
    driver: unknown,
    impls: Record<string, Record<string, (...args: unknown[]) => unknown>>,
  ) => Record<string, number>;
  encodeFrame: (values: unknown[]) => Uint8Array;
  decodeFrame: (bytes: Uint8Array) => unknown[];
}

describe("integration: import-resource-ops fixture (35-import-resource-ops)", () => {
  it("registers a single provider covering freestanding + all resource-op funcs (funcCount=6)", async () => {
    const { registerHostProviders } = (await import(
      FIXTURE
    )) as ImportResourceOpsModule;
    const driver = makeStubDriver();

    const handles = registerHostProviders(driver, {
      "local:demo/store": {
        version: () => 1,
        reset: () => undefined,
        "[constructor]bucket": (_name: string) => 1,
        "[method]bucket.put": (_h: number, _k: string, _v: number[]) =>
          undefined,
        "[method]bucket.get": (_h: number, _k: string) => undefined,
        "[static]bucket.stat": () => 0,
      },
    });

    expect(Object.keys(handles)).toEqual(["local:demo/store"]);
    expect(driver.registeredProviders).toEqual([
      {
        interfaceName: "local:demo/store",
        funcCount: 6,
        handle: handles["local:demo/store"]!,
      },
    ]);
  });

  it("dispatches every wire ordinal — freestanding, constructor, methods, static — through the impl object", async () => {
    const { registerHostProviders, encodeFrame, decodeFrame } = (await import(
      FIXTURE
    )) as ImportResourceOpsModule;

    const driver = makeStubDriver();
    // Host-side handle table: constructor mints a handle; methods
    // decode borrow<self> to raw u32 and look up the JS-side backing
    // object; static needs no handle. This is the exact pattern a
    // wasi-polyfill-style provider follows.
    interface Bucket {
      name: string;
      entries: Map<string, Uint8Array>;
    }
    const buckets = createHandleTable<Bucket>();
    let statCalls = 0;

    const handles = registerHostProviders(driver, {
      "local:demo/store": {
        version: () => 42,
        reset: () => undefined,
        "[constructor]bucket": (name: string) =>
          buckets.insert({ name, entries: new Map() }),
        "[method]bucket.put": (h: number, key: string, value: number[]) => {
          buckets.get(h).entries.set(key, new Uint8Array(value));
        },
        "[method]bucket.get": (h: number, key: string) => {
          const b = buckets.get(h).entries.get(key);
          return b ? Array.from(b) : undefined;
        },
        "[static]bucket.stat": () => ++statCalls,
      },
    });
    const router = driver.routers.get(handles["local:demo/store"]!)!;

    // Wire order (matches wit-parser's `iface.functions` IndexMap):
    //   0: version                                 (freestanding)
    //   1: reset                                   (freestanding)
    //   2: [constructor]bucket                     (constructor)
    //   3: [method]bucket.put                      (method)
    //   4: [method]bucket.get                      (method)
    //   5: [static]bucket.stat                     (static)

    // 0: version() -> 42
    expect(decodeFrame(await router(0, encodeFrame([])))).toEqual([
      { tag: "u32", val: 42 },
    ]);

    // 1: reset() -> empty frame
    expect(decodeFrame(await router(1, encodeFrame([])))).toEqual([]);

    // 2: [constructor]bucket("cache") -> own<bucket> u32=1
    const ctorResult = decodeFrame(
      await router(2, encodeFrame([{ tag: "string", val: "cache" }])),
    );
    expect(ctorResult).toEqual([{ tag: "own", handle: 1 }]);

    // 3: [method]bucket.put(borrow=1, "k", [1,2,3]) -> empty
    const putFrame = encodeFrame([
      { tag: "borrow", handle: 1 },
      { tag: "string", val: "k" },
      {
        tag: "list",
        items: [1, 2, 3].map((n) => ({ tag: "u8", val: n })),
      },
    ]);
    expect(decodeFrame(await router(3, putFrame))).toEqual([]);

    // 4: [method]bucket.get(borrow=1, "k") -> option<list<u8>> = some
    const getFrame = encodeFrame([
      { tag: "borrow", handle: 1 },
      { tag: "string", val: "k" },
    ]);
    const getResult = decodeFrame(await router(4, getFrame));
    expect(getResult).toEqual([
      {
        tag: "option",
        value: {
          tag: "list",
          items: [1, 2, 3].map((n) => ({ tag: "u8", val: n })),
        },
      },
    ]);

    // 5: [static]bucket.stat() -> u32=1
    expect(decodeFrame(await router(5, encodeFrame([])))).toEqual([
      { tag: "u32", val: 1 },
    ]);
    expect(statCalls).toBe(1);
  });

  it("[constructor] accepts either a raw u32 or a wrapper carrying .__handle", async () => {
    const { registerHostProviders, encodeFrame, decodeFrame } = (await import(
      FIXTURE
    )) as ImportResourceOpsModule;

    const driver = makeStubDriver();
    const handles = registerHostProviders(driver, {
      "local:demo/store": {
        version: () => 0,
        reset: () => undefined,
        // Return a wrapper-like shape — the emitter's encoder chooses
        // `.__handle` when present, otherwise the value itself.
        "[constructor]bucket": (_name: string) => ({ __handle: 99 }),
        "[method]bucket.put": () => undefined,
        "[method]bucket.get": () => undefined,
        "[static]bucket.stat": () => 0,
      },
    });
    const router = driver.routers.get(handles["local:demo/store"]!)!;

    const ctorResult = decodeFrame(
      await router(2, encodeFrame([{ tag: "string", val: "cache" }])),
    );
    expect(ctorResult).toEqual([{ tag: "own", handle: 99 }]);
  });

  it("router throws a targeted error when the impl is missing a resource op", async () => {
    const { registerHostProviders, encodeFrame } = (await import(
      FIXTURE
    )) as ImportResourceOpsModule;

    const driver = makeStubDriver();
    // Deliberately omit `[method]bucket.put` — a workload that lowers
    // it should see a legible per-name error rather than a silent
    // wire-shape mismatch.
    const handles = registerHostProviders(driver, {
      "local:demo/store": {
        version: () => 0,
        reset: () => undefined,
        "[constructor]bucket": () => 0,
        "[method]bucket.get": () => undefined,
        "[static]bucket.stat": () => 0,
      },
    });
    const router = driver.routers.get(handles["local:demo/store"]!)!;

    expect(() =>
      router(
        3,
        encodeFrame([
          { tag: "borrow", handle: 0 },
          { tag: "string", val: "k" },
          { tag: "list", items: [] },
        ]),
      ),
    ).toThrow(/missing impl for \[method\]bucket\.put/);
  });

  it("buildImportBindings turns the handle map into instantiateWithImports input", async () => {
    const { registerHostProviders } = (await import(
      FIXTURE
    )) as ImportResourceOpsModule;
    const driver = makeStubDriver();
    const handles = registerHostProviders(driver, {
      "local:demo/store": {
        version: () => 0,
        reset: () => undefined,
        "[constructor]bucket": () => 0,
        "[method]bucket.put": () => undefined,
        "[method]bucket.get": () => undefined,
        "[static]bucket.stat": () => 0,
      },
    });
    expect(buildImportBindings(handles)).toEqual([
      {
        interfaceName: "local:demo/store",
        providerHandle: handles["local:demo/store"],
      },
    ]);
  });
});
