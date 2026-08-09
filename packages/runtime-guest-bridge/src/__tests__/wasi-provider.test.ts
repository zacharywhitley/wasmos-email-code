import { describe, expect, it, vi } from "vitest";
import type { Polyfill } from "@tegmentum/wasi-polyfill/wasip2";
import {
  buildWasiImpls,
  registerMissingImpl,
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

    const { impls, missing, denied, droppedResourceOps } = await buildWasiImpls(
      polyfill,
      ["wasi:cli/environment@0.2.6"],
    );

    expect(missing).toEqual([]);
    expect(denied).toEqual([]);
    expect(droppedResourceOps).toEqual([]);
    expect(Object.keys(impls)).toEqual(["wasi:cli/environment@0.2.6"]);
    const cli = impls["wasi:cli/environment@0.2.6"]!;
    expect(Object.keys(cli).sort()).toEqual([
      "getArguments",
      "getEnvironment",
      "initialCwd",
    ]);
    expect((cli["getEnvironment"] as () => unknown)()).toEqual([["FOO", "bar"]]);
  });

  it("routes resource ops under their WIT flat name, drops only [resource-drop] as audit-only", async () => {
    // Filesystem-like plugin — the polyfill's OPFS/IDB plugins expose
    // resource methods; the router must dispatch them by wire ordinal
    // so any component that lowers `descriptor.read-via-stream` boots.
    const polyfill = stubPolyfill(async (ifaces) => {
      const imports: Record<string, Record<string, unknown>> = {};
      for (const iface of ifaces) {
        const key = `${iface.package}/${iface.name}@${iface.version}`;
        imports[key] = {
          "filesystem-error-code": () => "access",
          "[method]descriptor.read-via-stream": (handle: number) => handle,
          "[constructor]descriptor": (path: string) => path.length,
          "[static]descriptor.metadata": () => ({}),
          "[resource-drop]descriptor": () => undefined,
        };
      }
      return { imports, loaded: ifaces, missing: [], denied: [] };
    });

    const { impls, droppedResourceOps } = await buildWasiImpls(polyfill, [
      "wasi:filesystem/types@0.2.6",
    ]);

    expect(Object.keys(impls["wasi:filesystem/types@0.2.6"]!).sort()).toEqual([
      "[constructor]descriptor",
      "[method]descriptor.read-via-stream",
      "[static]descriptor.metadata",
      "filesystemErrorCode",
    ]);
    expect(droppedResourceOps).toEqual([
      "wasi:filesystem/types@0.2.6::[resource-drop]descriptor",
    ]);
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
