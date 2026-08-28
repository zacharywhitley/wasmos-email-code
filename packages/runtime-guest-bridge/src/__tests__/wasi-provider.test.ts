import { describe, expect, it, vi } from "vitest";
import type { Polyfill } from "@wasmos/wasi-plugins";
import type { RuntimeGuestDriver } from "../driver-types.js";
import {
  buildIsResourceImportedFromIntrospect,
  buildResolveFuncNamesFromIntrospect,
  buildResolveTypeIdxFromIntrospect,
  buildWasiImpls,
  disposeAllImportedResources,
  disposeImportedResource,
  registerMissingImpl,
  wireDropDispatchers,
  type DropDispatchers,
  type IntrospectManifestForResolver,
} from "../wasi-provider.js";
import { makeStubDriver } from "../dispatch.js";

// Type-cheat: the polyfill's public type surface is large, and the
// bridge only calls `getImports`. Casting a minimal stub through
// `unknown` here keeps the tests independent of every polyfill option
// mode / plugin registry knob.
type MinimalPolyfill = Pick<Polyfill, "getImports">;
function stubPolyfill(impl: MinimalPolyfill["getImports"]): Polyfill {
  return { getImports: impl } as unknown as Polyfill;
}

describe("buildWasiImpls", () => {
  it("rekeys polyfill kebab-case function names into safeIdent camelCase", async () => {
    const polyfill = stubPolyfill(async (ifaces, _options) => {
      // The polyfill's imports Record is keyed by the FULL interface
      // string in non-jco mode (formatInterfaceString) — mirror that.
      const imports: Record<string, Record<string, unknown>> = {};
      for (const iface of ifaces) {
        const key = `${iface.package}/${iface.name}@${iface.version}`;
        if (iface.package === "wasi:cli" && iface.name === "environment") {
          imports[key] = {
            "get-environment": () => [["FOO", "bar"]],
            "get-arguments": () => ["a", "b"],
            "initial-cwd": () => "/",
          };
        }
      }
      return { imports, loaded: ifaces, missing: [], denied: [] };
    });

    const { impls, missing, denied, droppedResourceOps, dropDispatchers } =
      await buildWasiImpls(polyfill, ["wasi:cli/environment@0.2.6"]);

    expect(missing).toEqual([]);
    expect(denied).toEqual([]);
    expect(droppedResourceOps).toEqual([]);
    expect(dropDispatchers).toEqual({});
    expect(Object.keys(impls)).toEqual(["wasi:cli/environment@0.2.6"]);
    const cli = impls["wasi:cli/environment@0.2.6"]!;
    expect(Object.keys(cli).sort()).toEqual([
      "getArguments",
      "getEnvironment",
      "initialCwd",
    ]);
    expect((cli["getEnvironment"] as () => unknown)()).toEqual([["FOO", "bar"]]);
  });

  it("routes resource ops under their WIT flat name, captures [resource-drop] into dropDispatchers", async () => {
    // Filesystem-like plugin — the polyfill's OPFS/IDB plugins expose
    // resource methods; the router must dispatch them by wire ordinal
    // so any component that lowers `descriptor.read-via-stream` boots.
    const dropFn = vi.fn((_handle: number) => undefined);
    const polyfill = stubPolyfill(async (ifaces) => {
      const imports: Record<string, Record<string, unknown>> = {};
      for (const iface of ifaces) {
        const key = `${iface.package}/${iface.name}@${iface.version}`;
        imports[key] = {
          "filesystem-error-code": () => "access",
          "[method]descriptor.read-via-stream": (handle: number) => handle,
          "[constructor]descriptor": (path: string) => path.length,
          "[static]descriptor.metadata": () => ({}),
          "[resource-drop]descriptor": dropFn,
        };
      }
      return { imports, loaded: ifaces, missing: [], denied: [] };
    });

    const { impls, droppedResourceOps, dropDispatchers } = await buildWasiImpls(
      polyfill,
      ["wasi:filesystem/types@0.2.6"],
    );

    expect(Object.keys(impls["wasi:filesystem/types@0.2.6"]!).sort()).toEqual([
      "[constructor]descriptor",
      "[method]descriptor.read-via-stream",
      "[static]descriptor.metadata",
      "filesystemErrorCode",
    ]);
    // Back-compat audit list still populated.
    expect(droppedResourceOps).toEqual([
      "wasi:filesystem/types@0.2.6::[resource-drop]descriptor",
    ]);
    // Structured dispatcher captured — the seam a future runtime
    // callback will call, and the shape shutdown helpers consume.
    expect(Object.keys(dropDispatchers)).toEqual([
      "wasi:filesystem/types@0.2.6",
    ]);
    expect(
      dropDispatchers["wasi:filesystem/types@0.2.6"]!["descriptor"],
    ).toBe(dropFn);
  });

  it("requests jcoCompat=false so raw u32 handles cross the boundary", async () => {
    const getImports = vi.fn(async () => ({
      imports: {},
      loaded: [],
      missing: [],
      denied: [],
    }));
    const polyfill = stubPolyfill(getImports as unknown as Polyfill["getImports"]);
    await buildWasiImpls(polyfill, ["wasi:random/random@0.2.6"]);
    expect(getImports).toHaveBeenCalledTimes(1);
    const options = getImports.mock.calls[0]![1] as {
      jcoCompat?: boolean;
      throwOnMissing?: boolean;
      throwOnDenied?: boolean;
    };
    expect(options.jcoCompat).toBe(false);
    expect(options.throwOnMissing).toBe(false);
    expect(options.throwOnDenied).toBe(false);
  });

  it("propagates missing and denied lists formatted with version suffix", async () => {
    const polyfill = stubPolyfill(async (ifaces) => ({
      imports: {},
      loaded: [],
      missing: [ifaces[0]!],
      denied: [ifaces[1]!],
    }));

    const { impls, missing, denied } = await buildWasiImpls(
      polyfill,
      ["wasi:sockets/tcp@0.2.6", "wasi:filesystem/types@0.2.6"],
      { throwOnMissing: false, throwOnDenied: false },
    );

    expect(impls).toEqual({});
    expect(missing).toEqual(["wasi:sockets/tcp@0.2.6"]);
    expect(denied).toEqual(["wasi:filesystem/types@0.2.6"]);
  });

  it("throws on invalid WIT interface strings", async () => {
    const polyfill = stubPolyfill(async () => ({
      imports: {},
      loaded: [],
      missing: [],
      denied: [],
    }));
    await expect(
      buildWasiImpls(polyfill, ["not-a-valid-interface-string"]),
    ).rejects.toThrow(/invalid WIT interface string/);
  });
});

describe("disposeImportedResource", () => {
  it("invokes the per-resource drop fn with the u32-coerced handle", () => {
    const drop = vi.fn((_handle: number) => undefined);
    const dispatchers: DropDispatchers = {
      "wasi:filesystem/types@0.2.6": { descriptor: drop },
    };
    // Feed a signed-looking value to prove the >>> 0 coercion.
    expect(
      disposeImportedResource(
        dispatchers,
        "wasi:filesystem/types@0.2.6",
        "descriptor",
        -1,
      ),
    ).toBe(true);
    expect(drop).toHaveBeenCalledTimes(1);
    expect(drop).toHaveBeenCalledWith(0xffff_ffff);
  });

  it("returns false when the interface or resource has no dispatcher", () => {
    const drop = vi.fn();
    const dispatchers: DropDispatchers = {
      "wasi:io/streams@0.2.6": { "input-stream": drop },
    };
    expect(
      disposeImportedResource(
        dispatchers,
        "wasi:sockets/tcp@0.2.6",
        "tcp-socket",
        1,
      ),
    ).toBe(false);
    expect(
      disposeImportedResource(
        dispatchers,
        "wasi:io/streams@0.2.6",
        "output-stream",
        1,
      ),
    ).toBe(false);
    expect(drop).not.toHaveBeenCalled();
  });

  it("lets errors from the polyfill drop fn bubble to the caller", () => {
    const dispatchers: DropDispatchers = {
      "wasi:io/streams@0.2.6": {
        "input-stream": () => {
          throw new Error("plugin drop failed");
        },
      },
    };
    expect(() =>
      disposeImportedResource(
        dispatchers,
        "wasi:io/streams@0.2.6",
        "input-stream",
        1,
      ),
    ).toThrow(/plugin drop failed/);
  });
});

describe("disposeAllImportedResources", () => {
  it("invokes drop for every live handle, aggregates counts", () => {
    const fsDrop = vi.fn();
    const inDrop = vi.fn();
    const outDrop = vi.fn();
    const dispatchers: DropDispatchers = {
      "wasi:filesystem/types@0.2.6": { descriptor: fsDrop },
      "wasi:io/streams@0.2.6": {
        "input-stream": inDrop,
        "output-stream": outDrop,
      },
    };
    const result = disposeAllImportedResources(dispatchers, {
      "wasi:filesystem/types@0.2.6": { descriptor: [3, 5, 7] },
      "wasi:io/streams@0.2.6": {
        "input-stream": new Set([1, 2]),
        "output-stream": [11],
      },
    });
    expect(result.dropped).toBe(6);
    expect(result.errors).toEqual([]);
    expect(result.unhandled).toEqual([]);
    expect(fsDrop.mock.calls.map((c) => c[0])).toEqual([3, 5, 7]);
    expect(inDrop.mock.calls.map((c) => c[0]).sort()).toEqual([1, 2]);
    expect(outDrop).toHaveBeenCalledWith(11);
  });

  it("continues past failures and records them without abort", () => {
    const err = new Error("gpu context lost");
    const failing = vi.fn(() => {
      throw err;
    });
    const ok = vi.fn();
    const dispatchers: DropDispatchers = {
      "wasi:gpu/types@0.2.6": {
        "gpu-buffer": failing,
        "gpu-texture": ok,
      },
    };
    const result = disposeAllImportedResources(dispatchers, {
      "wasi:gpu/types@0.2.6": {
        "gpu-buffer": [1, 2],
        "gpu-texture": [9],
      },
    });
    expect(result.dropped).toBe(1);
    expect(result.errors).toEqual([
      {
        interfaceName: "wasi:gpu/types@0.2.6",
        resourceName: "gpu-buffer",
        handle: 1,
        error: err,
      },
      {
        interfaceName: "wasi:gpu/types@0.2.6",
        resourceName: "gpu-buffer",
        handle: 2,
        error: err,
      },
    ]);
    expect(ok).toHaveBeenCalledWith(9);
  });

  it("records unhandled tuples when no dispatcher covers a live handle", () => {
    const drop = vi.fn();
    const dispatchers: DropDispatchers = {
      "wasi:io/streams@0.2.6": { "input-stream": drop },
    };
    const result = disposeAllImportedResources(dispatchers, {
      "wasi:io/streams@0.2.6": {
        "input-stream": [1],
        "output-stream": [4],
      },
      "wasi:sockets/tcp@0.2.6": { "tcp-socket": [7] },
    });
    expect(result.dropped).toBe(1);
    expect(result.unhandled.sort()).toEqual([
      "wasi:io/streams@0.2.6::output-stream::4",
      "wasi:sockets/tcp@0.2.6::tcp-socket::7",
    ]);
    expect(result.errors).toEqual([]);
    expect(drop).toHaveBeenCalledWith(1);
  });
});

describe("wireDropDispatchers", () => {
  /**
   * Minimal driver stub augmented with the nm3 `onImportedResourceDrop`
   * method. Records every (typeIdx → cb | null) call so tests can
   * inspect registrations + fire the observer to confirm it forwards
   * to the polyfill's drop fn.
   */
  interface RecordingDriver extends RuntimeGuestDriver {
    readonly observers: Map<number, ((handle: number) => void) | null>;
    readonly observerCalls: Array<{
      instanceHandle: number;
      typeIdx: number;
      cb: ((handle: number) => void) | null;
    }>;
  }
  function makeRecordingDriver(overrides?: {
    onImportedResourceDrop?: RuntimeGuestDriver["onImportedResourceDrop"];
  }): RecordingDriver {
    const observers = new Map<number, ((handle: number) => void) | null>();
    const observerCalls: RecordingDriver["observerCalls"] = [];
    const base = makeStubDriver();
    const recording: RecordingDriver = Object.assign(base, {
      observers,
      observerCalls,
      onImportedResourceDrop:
        overrides?.onImportedResourceDrop ??
        ((instanceHandle: number, typeIdx: number, cb) => {
          observerCalls.push({ instanceHandle, typeIdx, cb });
          if (cb === null) observers.delete(typeIdx);
          else observers.set(typeIdx, cb);
        }),
    });
    return recording;
  }

  it("throws a targeted diagnostic when the driver lacks onImportedResourceDrop", () => {
    const driver = makeStubDriver();
    const dispatchers: DropDispatchers = {
      "wasi:filesystem/types@0.2.6": { descriptor: () => undefined },
    };
    expect(() =>
      wireDropDispatchers(driver, 42, dispatchers, {
        resolveTypeIdx: () => 7,
      }),
    ).toThrow(/onImportedResourceDrop/);
  });

  it("registers one observer per (iface, resource) pair; fires forward the reclaimed handle", () => {
    const fsDrop = vi.fn();
    const inDrop = vi.fn();
    const outDrop = vi.fn();
    const dispatchers: DropDispatchers = {
      "wasi:filesystem/types@0.2.6": { descriptor: fsDrop },
      "wasi:io/streams@0.2.6": {
        "input-stream": inDrop,
        "output-stream": outDrop,
      },
    };
    const typeIdxMap: Record<string, Record<string, number>> = {
      "wasi:filesystem/types@0.2.6": { descriptor: 11 },
      "wasi:io/streams@0.2.6": {
        "input-stream": 12,
        "output-stream": 13,
      },
    };
    const driver = makeRecordingDriver();
    const result = wireDropDispatchers(driver, 777, dispatchers, {
      resolveTypeIdx: (iface, res) => typeIdxMap[iface]?.[res],
    });

    expect(result.wired).toBe(3);
    expect(result.unresolved).toEqual([]);
    expect(driver.observerCalls.map((c) => c.typeIdx).sort()).toEqual([
      11, 12, 13,
    ]);
    // instanceHandle is threaded verbatim on every registration.
    expect(driver.observerCalls.every((c) => c.instanceHandle === 777)).toBe(
      true,
    );

    // Fire each observer with a signed-looking value to prove the
    // >>> 0 coercion on the way into the polyfill's drop fn.
    driver.observers.get(11)!(-1);
    driver.observers.get(12)!(5);
    driver.observers.get(13)!(0);
    expect(fsDrop).toHaveBeenCalledWith(0xffff_ffff);
    expect(inDrop).toHaveBeenCalledWith(5);
    expect(outDrop).toHaveBeenCalledWith(0);
  });

  it("records unresolved pairs when resolveTypeIdx returns undefined; still wires the rest", () => {
    const fsDrop = vi.fn();
    const sockDrop = vi.fn();
    const dispatchers: DropDispatchers = {
      "wasi:filesystem/types@0.2.6": { descriptor: fsDrop },
      "wasi:sockets/tcp@0.2.6": { "tcp-socket": sockDrop },
    };
    const driver = makeRecordingDriver();
    const result = wireDropDispatchers(driver, 900, dispatchers, {
      resolveTypeIdx: (iface, res) =>
        iface === "wasi:filesystem/types@0.2.6" && res === "descriptor"
          ? 4
          : undefined,
    });

    expect(result.wired).toBe(1);
    expect(result.unresolved).toEqual([
      {
        interfaceName: "wasi:sockets/tcp@0.2.6",
        resourceName: "tcp-socket",
      },
    ]);
    expect(driver.observerCalls).toHaveLength(1);
    expect(driver.observerCalls[0]!.typeIdx).toBe(4);
  });

  it("routes undefined typeIdx to notImported when isResourceImported returns false; unresolved otherwise", () => {
    // Componentize-js subtype scenario: the compiled component imports
    // `descriptor` from `wasi:filesystem/types` (SpiderMonkey stdio)
    // but not `directory-entry-stream` (no dir enumeration). The
    // polyfill's dispatcher map covers both; the subtype filter
    // silences the latter and warn-reports the former as a real
    // walker gap.
    const fsDrop = vi.fn();
    const dirDrop = vi.fn();
    const gapDrop = vi.fn();
    const dispatchers: DropDispatchers = {
      "wasi:filesystem/types@0.2.10": {
        descriptor: fsDrop,
        "directory-entry-stream": dirDrop,
      },
      "wasi:io/streams@0.2.10": { "input-stream": gapDrop },
    };
    const driver = makeRecordingDriver();
    const result = wireDropDispatchers(driver, 1234, dispatchers, {
      resolveTypeIdx: (iface, res) =>
        iface === "wasi:filesystem/types@0.2.10" && res === "descriptor"
          ? 26
          : undefined,
      isResourceImported: (iface, res) => {
        if (iface === "wasi:filesystem/types@0.2.10") return res === "descriptor";
        // `input-stream` IS imported by the component but the resolver
        // couldn't produce a typeIdx — that's a real walker gap and
        // must land in `unresolved`.
        if (iface === "wasi:io/streams@0.2.10") return res === "input-stream";
        return false;
      },
    });

    expect(result.wired).toBe(1);
    expect(result.unresolved).toEqual([
      { interfaceName: "wasi:io/streams@0.2.10", resourceName: "input-stream" },
    ]);
    expect(result.notImported).toEqual([
      {
        interfaceName: "wasi:filesystem/types@0.2.10",
        resourceName: "directory-entry-stream",
      },
    ]);
    expect(driver.observerCalls).toHaveLength(1);
    expect(driver.observerCalls[0]!.typeIdx).toBe(26);
  });

  it("preserves legacy unresolved-bucket behaviour when isResourceImported is not supplied", () => {
    const dispatchers: DropDispatchers = {
      "wasi:filesystem/types@0.2.10": {
        descriptor: vi.fn(),
        "directory-entry-stream": vi.fn(),
      },
    };
    const driver = makeRecordingDriver();
    const result = wireDropDispatchers(driver, 1, dispatchers, {
      resolveTypeIdx: (_iface, res) => (res === "descriptor" ? 7 : undefined),
    });

    expect(result.wired).toBe(1);
    expect(result.unresolved).toEqual([
      {
        interfaceName: "wasi:filesystem/types@0.2.10",
        resourceName: "directory-entry-stream",
      },
    ]);
    expect(result.notImported).toEqual([]);
  });

  it("swallows errors from the polyfill drop fn — observer is fire-and-forget", () => {
    const failing = vi.fn(() => {
      throw new Error("plugin drop failed");
    });
    const dispatchers: DropDispatchers = {
      "wasi:gpu/types@0.2.6": { "gpu-buffer": failing },
    };
    const driver = makeRecordingDriver();
    wireDropDispatchers(driver, 5, dispatchers, {
      resolveTypeIdx: () => 42,
    });
    // Firing the observer must NOT throw even though the drop fn does.
    expect(() => driver.observers.get(42)!(1)).not.toThrow();
    expect(failing).toHaveBeenCalledWith(1);
  });

  it("dispose() unregisters every observer this call installed (null cb, idempotent)", () => {
    const drop = vi.fn();
    const dispatchers: DropDispatchers = {
      "wasi:io/streams@0.2.6": {
        "input-stream": drop,
        "output-stream": drop,
      },
    };
    const driver = makeRecordingDriver();
    const { dispose } = wireDropDispatchers(driver, 33, dispatchers, {
      resolveTypeIdx: (_iface, res) => (res === "input-stream" ? 21 : 22),
    });
    expect(driver.observers.size).toBe(2);

    dispose();
    // Two unregister calls (typeIdx 21 + 22), both with cb === null.
    const unregisters = driver.observerCalls.filter((c) => c.cb === null);
    expect(unregisters.map((c) => c.typeIdx).sort()).toEqual([21, 22]);
    expect(driver.observers.size).toBe(0);

    // A second dispose is a no-op — no additional driver calls.
    const before = driver.observerCalls.length;
    dispose();
    expect(driver.observerCalls.length).toBe(before);
  });

  it("dispose() swallows teardown-time throws from onImportedResourceDrop", () => {
    let removeCalls = 0;
    const driver = makeRecordingDriver({
      onImportedResourceDrop: (_instance, typeIdx, cb) => {
        if (cb === null) {
          removeCalls++;
          throw new Error("stale instance handle");
        }
        // Register succeeds — record the observer.
        (driver.observers as Map<number, unknown>).set(typeIdx, cb);
      },
    });
    const dispatchers: DropDispatchers = {
      "wasi:filesystem/types@0.2.6": { descriptor: vi.fn() },
    };
    const { dispose } = wireDropDispatchers(driver, 1, dispatchers, {
      resolveTypeIdx: () => 8,
    });
    // A throwing unregister must not abort the sweep or bubble.
    expect(() => dispose()).not.toThrow();
    expect(removeCalls).toBe(1);
  });
});

describe("registerMissingImpl", () => {
  it("registers a provider handle whose router throws with a targeted message", () => {
    const driver = makeStubDriver();
    const handle = registerMissingImpl(driver, "wasi:sockets/tcp@0.2.6", 7);

    expect(driver.registeredProviders).toEqual([
      { interfaceName: "wasi:sockets/tcp@0.2.6", funcCount: 7, handle },
    ]);
    const router = driver.routers.get(handle)!;
    expect(() => router(3, new Uint8Array())).toThrow(
      /wasi:sockets\/tcp@0\.2\.6.*funcIdx=3/,
    );
  });
});

// -------------------------------------------------------------------
// FU-1 (2026-08-15) — resolver builder for the introspect manifest.
// -------------------------------------------------------------------
describe("buildResolveTypeIdxFromIntrospect", () => {
  it("builds an O(1) (iface, res) → typeIdx lookup from a real-shaped manifest", () => {
    const manifest: IntrospectManifestForResolver = {
      imports: [
        {
          name: "wasi:cli/environment@0.2.6",
          kind: "instance",
          // No resources — a freestanding-func interface. Skipped.
        },
        {
          name: "wasi:io/streams@0.2.9",
          kind: "instance",
          resources: [
            { name: "input-stream", typeIdx: 41 },
            { name: "output-stream", typeIdx: 42 },
          ],
        },
        {
          name: "wasi:filesystem/types@0.2.9",
          kind: "instance",
          resources: [{ name: "descriptor", typeIdx: 88 }],
        },
      ],
    };
    const resolve = buildResolveTypeIdxFromIntrospect(manifest);
    expect(resolve("wasi:io/streams@0.2.9", "input-stream")).toBe(41);
    expect(resolve("wasi:io/streams@0.2.9", "output-stream")).toBe(42);
    expect(resolve("wasi:filesystem/types@0.2.9", "descriptor")).toBe(88);
  });

  it("returns undefined for unknown interfaces and unknown resources", () => {
    const manifest: IntrospectManifestForResolver = {
      imports: [
        {
          name: "wasi:io/streams@0.2.9",
          kind: "instance",
          resources: [{ name: "input-stream", typeIdx: 7 }],
        },
      ],
    };
    const resolve = buildResolveTypeIdxFromIntrospect(manifest);
    // Unknown interface (typo / different version).
    expect(resolve("wasi:io/streams@0.2.6", "input-stream")).toBeUndefined();
    // Known interface, unknown resource.
    expect(resolve("wasi:io/streams@0.2.9", "output-stream")).toBeUndefined();
    // Known interface with a resource declared, lookup differing by case.
    expect(resolve("wasi:io/streams@0.2.9", "Input-Stream")).toBeUndefined();
  });

  it("first-write-wins on duplicate (iface, res) pairs — deterministic against aliased manifests", () => {
    const manifest: IntrospectManifestForResolver = {
      imports: [
        {
          name: "wasi:io/streams@0.2.9",
          kind: "instance",
          // The wasm-cm emitter dedupes aliases before serialising, but
          // a hand-authored fixture (or a bug regression) might repeat
          // a name — we prefer the first typeIdx so lookup is stable.
          resources: [
            { name: "input-stream", typeIdx: 41 },
            { name: "input-stream", typeIdx: 99 },
          ],
        },
      ],
    };
    const resolve = buildResolveTypeIdxFromIntrospect(manifest);
    expect(resolve("wasi:io/streams@0.2.9", "input-stream")).toBe(41);
  });

  it("defensively skips imports that are non-instance kind, missing resources, or shape-corrupted", () => {
    const manifest = {
      imports: [
        // kind !== "instance" — the runtime never emits `resources`
        // on these, but the walker must still ignore any that slip in.
        {
          name: "some-func-import",
          kind: "func",
          signature: "func() -> u32",
          resources: [{ name: "should-be-ignored", typeIdx: 100 }],
        },
        // Missing `resources` — dropped silently.
        { name: "wasi:cli/environment@0.2.6", kind: "instance" },
        // Empty resources array — dropped silently.
        {
          name: "wasi:cli/exit@0.2.6",
          kind: "instance",
          resources: [],
        },
        // Corrupt entries inside a valid array — individual bad
        // entries are dropped, valid siblings survive.
        {
          name: "wasi:io/streams@0.2.9",
          kind: "instance",
          resources: [
            { typeIdx: 3 }, // missing name
            { name: "" as string, typeIdx: 4 }, // empty name
            { name: "input-stream", typeIdx: "not-a-number" as unknown as number }, // wrong type
            { name: "output-stream", typeIdx: 42 },
            null as unknown as { name: string; typeIdx: number }, // null entry
          ],
        },
      ],
    } as unknown as IntrospectManifestForResolver;
    const resolve = buildResolveTypeIdxFromIntrospect(manifest);
    // kind: "func" import fully ignored — even though it named a resource.
    expect(resolve("some-func-import", "should-be-ignored")).toBeUndefined();
    // Empty / missing resource lists silently produce no entries.
    expect(resolve("wasi:cli/environment@0.2.6", "anything")).toBeUndefined();
    expect(resolve("wasi:cli/exit@0.2.6", "anything")).toBeUndefined();
    // Corrupt entries dropped; the one valid sibling survives.
    expect(resolve("wasi:io/streams@0.2.9", "input-stream")).toBeUndefined();
    expect(resolve("wasi:io/streams@0.2.9", "output-stream")).toBe(42);
  });

  it("null / undefined / non-object manifest yields a resolver that returns undefined for every lookup", () => {
    for (const bad of [null, undefined, "not-an-object" as unknown as null, 42 as unknown as null]) {
      const resolve = buildResolveTypeIdxFromIntrospect(
        bad as IntrospectManifestForResolver | null | undefined,
      );
      expect(resolve("any", "thing")).toBeUndefined();
    }
    // Object shape with a non-array `imports` field is also handled.
    const resolve = buildResolveTypeIdxFromIntrospect(
      { imports: "not an array" } as unknown as IntrospectManifestForResolver,
    );
    expect(resolve("any", "thing")).toBeUndefined();
  });
});

describe("buildIsResourceImportedFromIntrospect", () => {
  it("returns true for (iface, res) present in the manifest, false otherwise", () => {
    const manifest: IntrospectManifestForResolver = {
      imports: [
        {
          name: "wasi:filesystem/types@0.2.10",
          kind: "instance",
          // Componentize-js subtype: SpiderMonkey uses `descriptor` for
          // stdio but does not enumerate directories, so it omits
          // `directory-entry-stream`.
          resources: [{ name: "descriptor", typeIdx: 26 }],
        },
        {
          name: "wasi:io/streams@0.2.10",
          kind: "instance",
          resources: [
            { name: "input-stream", typeIdx: 41 },
            { name: "output-stream", typeIdx: 42 },
          ],
        },
      ],
    };
    const has = buildIsResourceImportedFromIntrospect(manifest);
    expect(has("wasi:filesystem/types@0.2.10", "descriptor")).toBe(true);
    expect(has("wasi:filesystem/types@0.2.10", "directory-entry-stream")).toBe(false);
    expect(has("wasi:io/streams@0.2.10", "input-stream")).toBe(true);
    expect(has("wasi:io/streams@0.2.10", "output-stream")).toBe(true);
    // Unknown interface.
    expect(has("wasi:sockets/tcp@0.2.10", "tcp-socket")).toBe(false);
  });

  it("null / undefined manifest yields a permissive predicate (returns true) so legacy warn coverage is preserved", () => {
    // When introspect is unavailable the caller falls back to the
    // pre-FU-1 stub resolver (all undefined). If this predicate also
    // returned `false` in that state, every dispatcher would land in
    // `notImported` and no warn would fire — silently swallowing what
    // is genuinely a "polyfill state may leak" situation. Returning
    // `true` keeps every unresolved dispatcher on the warn path.
    for (const bad of [null, undefined]) {
      const has = buildIsResourceImportedFromIntrospect(bad);
      expect(has("any", "thing")).toBe(true);
    }
  });

  it("defensively skips imports that are non-instance kind or shape-corrupted (matches sibling resolver)", () => {
    const manifest = {
      imports: [
        {
          name: "some-func-import",
          kind: "func",
          resources: [{ name: "should-be-ignored", typeIdx: 100 }],
        },
        { name: "wasi:cli/exit@0.2.10", kind: "instance", resources: [] },
        {
          name: "wasi:io/streams@0.2.10",
          kind: "instance",
          resources: [
            { typeIdx: 3 }, // missing name
            { name: "input-stream", typeIdx: 41 },
            null,
          ],
        },
      ],
    } as unknown as IntrospectManifestForResolver;
    const has = buildIsResourceImportedFromIntrospect(manifest);
    expect(has("some-func-import", "should-be-ignored")).toBe(false);
    expect(has("wasi:cli/exit@0.2.10", "anything")).toBe(false);
    expect(has("wasi:io/streams@0.2.10", "input-stream")).toBe(true);
  });
});

describe("buildResolveFuncNamesFromIntrospect", () => {
  it("returns wire-order func names for instance imports that publish `functions`", () => {
    // bytecodealliance/wasm-tools#2618 fixture: an interface whose
    // wire order interleaves resource-typed exports with freestanding
    // functions. `functions[]` MUST reflect the compiled component's
    // canonical order, not WIT-source-file order.
    const manifest: IntrospectManifestForResolver = {
      imports: [
        {
          name: "poc:demo/ordering@1",
          kind: "instance",
          functions: ["method-c", "method-a", "method-b"],
        },
      ],
    };
    const resolve = buildResolveFuncNamesFromIntrospect(manifest);
    expect(resolve("poc:demo/ordering@1")).toEqual([
      "method-c",
      "method-a",
      "method-b",
    ]);
  });

  it("returns undefined for interfaces the manifest does not name", () => {
    const manifest: IntrospectManifestForResolver = {
      imports: [
        { name: "seen:iface@1", kind: "instance", functions: ["a"] },
      ],
    };
    const resolve = buildResolveFuncNamesFromIntrospect(manifest);
    expect(resolve("unseen:iface@1")).toBeUndefined();
  });

  it("skips non-instance imports and empty function arrays", () => {
    const manifest: IntrospectManifestForResolver = {
      imports: [
        { name: "bare-func", kind: "func" },
        { name: "empty:iface", kind: "instance", functions: [] },
        { name: "types-only:iface", kind: "instance" },
        { name: "good:iface", kind: "instance", functions: ["m1"] },
      ],
    };
    const resolve = buildResolveFuncNamesFromIntrospect(manifest);
    expect(resolve("bare-func")).toBeUndefined();
    expect(resolve("empty:iface")).toBeUndefined();
    expect(resolve("types-only:iface")).toBeUndefined();
    expect(resolve("good:iface")).toEqual(["m1"]);
  });

  it("returns an always-undefined resolver for null / undefined / non-object manifests", () => {
    for (const bad of [null, undefined, 42, "manifest", true]) {
      const resolve = buildResolveFuncNamesFromIntrospect(
        bad as unknown as IntrospectManifestForResolver,
      );
      expect(resolve("any:iface")).toBeUndefined();
    }
    const resolve = buildResolveFuncNamesFromIntrospect(
      { imports: "not an array" } as unknown as IntrospectManifestForResolver,
    );
    expect(resolve("any:iface")).toBeUndefined();
  });
});
