import { describe, expect, it, vi } from "vitest";
import type { Polyfill } from "@tegmentum/wasi-polyfill/wasip2";
import type { RuntimeGuestDriver } from "../driver-types.js";
import {
  buildWasiImpls,
  disposeAllImportedResources,
  disposeImportedResource,
  registerMissingImpl,
  wireDropDispatchers,
  type DropDispatchers,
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
