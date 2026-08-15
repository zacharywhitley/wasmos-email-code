import { describe, expect, it } from "vitest";
import {
  createCliPlugin,
  createClocksPlugin,
  createFilesystemPlugin,
  createIoPlugin,
  createRandomPlugin,
  createPolyfill,
  createPolicy,
  interfaceKey,
  formatInterfaceString,
} from "../index.js";
import type { WasiPlugin } from "../index.js";

// A tiny helper that assembles a permissive polyfill from the standard
// factory bundles — mirrors what the runtime-guest bridge's
// `createStandardPolyfill` will do post-rewire.
function assembleAllowAllPolyfill(bundles: Array<ReturnType<typeof createCliPlugin>>) {
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const merged: any = {};
  const plugins: WasiPlugin[] = [];
  const overrides: unknown[] = [];
  for (const bundle of bundles) {
    plugins.push(...bundle.plugins);
    const pc = bundle.policyConfig;
    if (!pc) continue;
    if (pc.env && typeof pc.env === "object") {
      merged.env = { ...(merged.env ?? {}), ...pc.env };
    }
    if (pc.preopens) merged.preopens = pc.preopens;
    if (pc.mkdirs) merged.mkdirs = pc.mkdirs;
    if (pc.overrides) overrides.push(...pc.overrides);
  }
  if (overrides.length) merged.overrides = overrides;
  // eslint-disable-next-line @typescript-eslint/no-explicit-any
  const policy = createPolicy({ defaultAllow: true, ...merged } as any);
  const polyfill = createPolyfill({ policy });
  for (const plugin of plugins) polyfill.registerPlugin(plugin);
  return polyfill;
}

describe("plugin factories", () => {
  describe("createCliPlugin", () => {
    it("returns the 10-interface cli plugin bundle", () => {
      const bundle = createCliPlugin();
      expect(bundle.plugins.length).toBe(10);
      const keys = bundle.plugins.map((p) => interfaceKey(p.witInterface));
      // 10 wasi:cli interfaces
      expect(keys).toEqual([
        "wasi:cli/environment",
        "wasi:cli/stdin",
        "wasi:cli/stdout",
        "wasi:cli/stderr",
        "wasi:cli/exit",
        "wasi:cli/terminal-input",
        "wasi:cli/terminal-output",
        "wasi:cli/terminal-stdin",
        "wasi:cli/terminal-stdout",
        "wasi:cli/terminal-stderr",
      ]);
    });

    it("omits policyConfig when no environment is supplied", () => {
      expect(createCliPlugin().policyConfig).toBeUndefined();
      expect(createCliPlugin({}).policyConfig).toBeUndefined();
    });

    it("threads environment into policyConfig.env", () => {
      const bundle = createCliPlugin({ environment: { FOO: "bar", BAZ: "qux" } });
      expect(bundle.policyConfig).toEqual({ env: { FOO: "bar", BAZ: "qux" } });
    });
  });

  describe("createClocksPlugin", () => {
    it("returns the two clocks plugins", () => {
      const bundle = createClocksPlugin();
      expect(bundle.plugins.map((p) => interfaceKey(p.witInterface))).toEqual([
        "wasi:clocks/monotonic-clock",
        "wasi:clocks/wall-clock",
      ]);
      expect(bundle.policyConfig).toBeUndefined();
    });

    it("monotonic-clock impl returns a nanosecond bigint", async () => {
      const polyfill = assembleAllowAllPolyfill([createClocksPlugin()]);
      const { imports } = await polyfill.getImports(
        [{ package: "wasi:clocks", name: "monotonic-clock", version: "0.2.0" }],
      );
      const clockImports = imports[
        formatInterfaceString({
          package: "wasi:clocks",
          name: "monotonic-clock",
          version: "0.2.0",
        })
      ] as Record<string, (...args: unknown[]) => unknown>;
      const now = clockImports["now"]!() as bigint;
      expect(typeof now).toBe("bigint");
      expect(now).toBeGreaterThanOrEqual(0n);
    });

    it("wall-clock impl returns { seconds, nanoseconds }", async () => {
      const polyfill = assembleAllowAllPolyfill([createClocksPlugin()]);
      const { imports } = await polyfill.getImports(
        [{ package: "wasi:clocks", name: "wall-clock", version: "0.2.0" }],
      );
      const clockImports = imports[
        formatInterfaceString({
          package: "wasi:clocks",
          name: "wall-clock",
          version: "0.2.0",
        })
      ] as Record<string, (...args: unknown[]) => unknown>;
      const now = clockImports["now"]!() as { seconds: bigint; nanoseconds: number };
      expect(typeof now.seconds).toBe("bigint");
      expect(typeof now.nanoseconds).toBe("number");
      expect(now.seconds).toBeGreaterThan(0n);
    });
  });

  describe("createIoPlugin", () => {
    it("returns poll + streams + error", () => {
      const bundle = createIoPlugin();
      expect(bundle.plugins.map((p) => interfaceKey(p.witInterface))).toEqual([
        "wasi:io/poll",
        "wasi:io/streams",
        "wasi:io/error",
      ]);
      expect(bundle.policyConfig).toBeUndefined();
    });

    it("assembled polyfill exposes the streams flat-fn map", async () => {
      const polyfill = assembleAllowAllPolyfill([createIoPlugin()]);
      const { imports } = await polyfill.getImports(
        [{ package: "wasi:io", name: "streams", version: "0.2.0" }],
      );
      const streamsImports = imports[
        formatInterfaceString({
          package: "wasi:io",
          name: "streams",
          version: "0.2.0",
        })
      ] as Record<string, (...args: unknown[]) => unknown>;
      // Sanity: the shape the runtime-guest bridge's buildWasiImpls
      // walker expects (bracket-flat resource op keys).
      expect(Object.keys(streamsImports).sort()).toContain(
        "[method]input-stream.read",
      );
      expect(Object.keys(streamsImports).sort()).toContain(
        "[method]output-stream.write",
      );
      expect(Object.keys(streamsImports).sort()).toContain(
        "[resource-drop]input-stream",
      );
    });
  });

  describe("createFilesystemPlugin", () => {
    it("returns filesystem types + preopens", () => {
      const bundle = createFilesystemPlugin();
      expect(bundle.plugins.map((p) => interfaceKey(p.witInterface))).toEqual([
        "wasi:filesystem/types",
        "wasi:filesystem/preopens",
      ]);
      expect(bundle.policyConfig).toBeUndefined();
    });

    it("threads preopens and mkdirs into policyConfig", () => {
      const bundle = createFilesystemPlugin({
        preopens: [{ path: "/" }],
        mkdirs: ["/.duckdb"],
      });
      // Preopens + mkdirs land under their canonical keys.
      expect(bundle.policyConfig?.preopens).toEqual([{ path: "/" }]);
      expect(bundle.policyConfig?.mkdirs).toEqual(["/.duckdb"]);
      // Preopens presence also flips the wasi:filesystem/preopens plugin
      // to the `memory` impl — the compiled-in default is `empty`
      // (returns no directories) for security, and the caller asking
      // for preopens is unambiguously opting out of that default.
      expect(bundle.policyConfig?.overrides).toEqual([
        {
          interface: {
            package: "wasi:filesystem",
            name: "preopens",
            version: "0.2.0",
          },
          implementation: "memory",
        },
      ]);
    });

    it("omits the preopens override when only mkdirs are supplied", () => {
      const bundle = createFilesystemPlugin({ mkdirs: ["/tmp"] });
      expect(bundle.policyConfig?.overrides).toBeUndefined();
      expect(bundle.policyConfig?.mkdirs).toEqual(["/tmp"]);
    });

    it("omits policyConfig when neither preopens nor mkdirs supplied", () => {
      expect(createFilesystemPlugin({}).policyConfig).toBeUndefined();
    });

    it("assembled polyfill exposes filesystem types flat-fn map", async () => {
      const bundle = createFilesystemPlugin({
        preopens: [{ path: "/" }],
      });
      const polyfill = assembleAllowAllPolyfill([
        createIoPlugin(),
        bundle,
      ]);
      const { imports } = await polyfill.getImports(
        [{ package: "wasi:filesystem", name: "types", version: "0.2.0" }],
      );
      const fsImports = imports[
        formatInterfaceString({
          package: "wasi:filesystem",
          name: "types",
          version: "0.2.0",
        })
      ] as Record<string, (...args: unknown[]) => unknown>;
      // Bridge's walker expects these bracket-flat keys.
      expect(Object.keys(fsImports)).toContain(
        "[method]descriptor.stat",
      );
      expect(Object.keys(fsImports)).toContain(
        "[method]descriptor.open-at",
      );
      expect(Object.keys(fsImports)).toContain(
        "[resource-drop]descriptor",
      );
    });

    it("preopens surfaces through wasi:filesystem/preopens.get-directories", async () => {
      const bundle = createFilesystemPlugin({
        preopens: [{ path: "/" }],
      });
      const polyfill = assembleAllowAllPolyfill([
        createIoPlugin(),
        bundle,
      ]);
      const { imports } = await polyfill.getImports(
        [{ package: "wasi:filesystem", name: "preopens", version: "0.2.0" }],
      );
      const preopensImports = imports[
        formatInterfaceString({
          package: "wasi:filesystem",
          name: "preopens",
          version: "0.2.0",
        })
      ] as Record<string, (...args: unknown[]) => unknown>;
      const dirs = preopensImports["get-directories"]!() as Array<
        [number, string]
      >;
      expect(Array.isArray(dirs)).toBe(true);
      expect(dirs.length).toBe(1);
      expect(dirs[0]![1]).toBe("/");
      // Descriptor handle allocation is 1-based via HandleRegistry.
      expect(typeof dirs[0]![0]).toBe("number");
      expect(dirs[0]![0]).toBeGreaterThan(0);
    });
  });

  describe("createRandomPlugin", () => {
    it("returns random + insecure + insecure-seed", () => {
      const bundle = createRandomPlugin();
      expect(bundle.plugins.map((p) => interfaceKey(p.witInterface))).toEqual([
        "wasi:random/random",
        "wasi:random/insecure",
        "wasi:random/insecure-seed",
      ]);
      expect(bundle.policyConfig).toBeUndefined();
    });

    it("random.get-random-bytes returns a Uint8Array of requested length", async () => {
      const polyfill = assembleAllowAllPolyfill([createRandomPlugin()]);
      const { imports } = await polyfill.getImports(
        [{ package: "wasi:random", name: "random", version: "0.2.0" }],
      );
      const randomImports = imports[
        formatInterfaceString({
          package: "wasi:random",
          name: "random",
          version: "0.2.0",
        })
      ] as Record<string, (...args: unknown[]) => unknown>;
      const bytes = randomImports["get-random-bytes"]!(32n) as Uint8Array;
      expect(bytes).toBeInstanceOf(Uint8Array);
      expect(bytes.length).toBe(32);
      // Statistically vanishingly unlikely to be all zeros.
      expect(bytes.some((b) => b !== 0)).toBe(true);
    });

    it("random.get-random-u64 returns a bigint", async () => {
      const polyfill = assembleAllowAllPolyfill([createRandomPlugin()]);
      const { imports } = await polyfill.getImports(
        [{ package: "wasi:random", name: "random", version: "0.2.0" }],
      );
      const randomImports = imports[
        formatInterfaceString({
          package: "wasi:random",
          name: "random",
          version: "0.2.0",
        })
      ] as Record<string, (...args: unknown[]) => unknown>;
      const value = randomImports["get-random-u64"]!() as bigint;
      expect(typeof value).toBe("bigint");
      expect(value).toBeGreaterThanOrEqual(0n);
    });
  });

  describe("assembly across families", () => {
    it("composed polyfill covers cli+clocks+io+filesystem+random", async () => {
      const polyfill = assembleAllowAllPolyfill([
        createCliPlugin({ environment: { HELLO: "world" } }),
        createClocksPlugin(),
        createIoPlugin(),
        createFilesystemPlugin({ preopens: [{ path: "/" }] }),
        createRandomPlugin(),
      ]);
      const { imports, missing, denied } = await polyfill.getImports([
        { package: "wasi:cli", name: "environment", version: "0.2.0" },
        { package: "wasi:cli", name: "stdout", version: "0.2.0" },
        { package: "wasi:cli", name: "exit", version: "0.2.0" },
        { package: "wasi:clocks", name: "monotonic-clock", version: "0.2.0" },
        { package: "wasi:io", name: "streams", version: "0.2.0" },
        { package: "wasi:io", name: "poll", version: "0.2.0" },
        { package: "wasi:filesystem", name: "types", version: "0.2.0" },
        { package: "wasi:filesystem", name: "preopens", version: "0.2.0" },
        { package: "wasi:random", name: "random", version: "0.2.0" },
      ]);
      expect(missing).toEqual([]);
      expect(denied).toEqual([]);
      expect(Object.keys(imports).length).toBe(9);

      // Verify environment threading survives the assembly.
      const envKey = formatInterfaceString({
        package: "wasi:cli",
        name: "environment",
        version: "0.2.0",
      });
      const envImports = imports[envKey] as Record<
        string,
        (...args: unknown[]) => unknown
      >;
      const env = envImports["get-environment"]!() as Array<[string, string]>;
      expect(env).toEqual([["HELLO", "world"]]);
    });
  });
});

describe("stream registry (io/streams primitive)", () => {
  it("MemoryInputStream reads back the bytes it was seeded with", async () => {
    const { MemoryInputStream, StreamRegistry } = await import(
      "../plugins/io/streams.js"
    );
    const registry = new StreamRegistry();
    const stream = new MemoryInputStream(new Uint8Array([1, 2, 3, 4, 5]));
    const handle = registry.register(stream);
    expect(handle).toBe(1);
    const got = stream.read(3n) as Uint8Array;
    expect(got).toEqual(new Uint8Array([1, 2, 3]));
    // Second read: two remaining bytes.
    const rest = stream.read(10n) as Uint8Array;
    expect(rest).toEqual(new Uint8Array([4, 5]));
    // Third read: past-EOF -> closed variant.
    const eof = stream.read(1n) as { tag: string };
    expect(eof.tag).toBe("closed");
    registry.drop(handle);
    expect(registry.get(handle)).toBeUndefined();
  });
});

describe("memory filesystem primitive", () => {
  it("mkdirp is idempotent and creates nested dirs", async () => {
    const {
      MemoryFileSystem,
      resetGlobalFilesystem,
    } = await import("../plugins/filesystem/impl-memory.js");
    resetGlobalFilesystem();
    const fs = new MemoryFileSystem();
    const first = fs.mkdirp("/tmp/nested/dir");
    expect(first.tag).toBe("ok");
    // Idempotent — second call returns ok too (matches the WASI mkdir
    // contract most guests rely on).
    const second = fs.mkdirp("/tmp/nested/dir");
    expect(second.tag).toBe("ok");
  });
});
