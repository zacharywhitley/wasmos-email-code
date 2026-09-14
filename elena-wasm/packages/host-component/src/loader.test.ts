import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  DEFAULT_PORTABLE_WASI_INTERFACES,
  fetchManifest,
  loadHostComponent,
  PortableWasmBootError,
  UnsupportedIsolationError,
  WorkerBootstrapTimeoutError,
  type PortableWasmBindingsModule,
  type PortableWasmDriver,
} from "./loader.js";
import { ManifestError } from "./manifest.js";
import { AdapterError } from "./adapter.js";
import {
  runWorkerDispatcher,
  WorkerAdapterError,
  type WorkerLike,
  type WorkerSelfLike,
} from "./worker/index.js";
import {
  BOOTSTRAP_KIND,
  HANDSHAKE_KIND,
  isWorkerBootstrap,
} from "./worker/envelope.js";
import { fileURLToPath, pathToFileURL } from "node:url";
import { mkdtempSync, writeFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

// Fixture-driven loader test: write a manifest + entrypoint into a
// tmp dir, then load through the real fetch/import path (fetch is
// stubbed to return the tmp manifest so we exercise the whole
// pipeline, including `URL` resolution + dynamic import).

let tmp: string;

beforeEach(() => {
  tmp = mkdtempSync(join(tmpdir(), "host-component-loader-"));
});

afterEach(() => {
  rmSync(tmp, { recursive: true, force: true });
  vi.restoreAllMocks();
});

function stubFetch(manifest: object): void {
  const globalObj = globalThis as unknown as {
    fetch?: (...args: unknown[]) => Promise<Response>;
  };
  globalObj.fetch = vi.fn(async () =>
    new Response(JSON.stringify(manifest), {
      status: 200,
      headers: { "content-type": "application/json" },
    }),
  );
}

const validManifest = {
  name: "js-host-log-fixture",
  world: "wasmos:log/log-implementer@0.1.0",
  entrypoint: "./fixture-ext.mjs",
  target: "browser-js",
  isolation: "trusted-realm",
  capabilities: { required: ["wasmos:log/log@0.1.0"] },
};

describe("fetchManifest", () => {
  it("fetches + parses a valid manifest", async () => {
    stubFetch(validManifest);
    const m = await fetchManifest("https://example.test/wasmos-extension.json");
    expect(m.name).toBe("js-host-log-fixture");
  });

  it("throws ManifestError on a non-OK fetch", async () => {
    const globalObj = globalThis as unknown as {
      fetch?: (...args: unknown[]) => Promise<Response>;
    };
    globalObj.fetch = vi.fn(async () =>
      new Response("not found", { status: 404, statusText: "Not Found" }),
    );
    await expect(
      fetchManifest("https://example.test/missing.json"),
    ).rejects.toBeInstanceOf(ManifestError);
  });
});

describe("loadHostComponent — happy path", () => {
  it("loads a valid trusted-realm host component end-to-end", async () => {
    // Write a minimal extension implementing the log world.
    const extPath = join(tmp, "fixture-ext.mjs");
    writeFileSync(
      extPath,
      `export const buffer = [];
export function write(level, message) {
  buffer.push({ level, message });
}
`,
      "utf-8",
    );
    stubFetch(validManifest);
    const baseUrl = pathToFileURL(`${tmp}/`).href;
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      baseUrl,
    );
    expect(component.manifest.name).toBe("js-host-log-fixture");
    expect(component.implementation.kind).toBe("host");
    if (component.implementation.kind === "host") {
      expect(component.implementation.world).toBe(
        "wasmos:log/log-implementer@0.1.0",
      );
    }
    component.adapter.invoke("write", ["info", "loaded and dispatched"]);
    // Read the module's exported buffer through the same specifier
    // the loader imported so we assert on the same module identity.
    const specifier = pathToFileURL(extPath).href;
    const mod = (await import(specifier)) as { buffer: unknown[] };
    expect(mod.buffer).toEqual([
      { level: "info", message: "loaded and dispatched" },
    ]);
    // Silence the unused-import lint on fileURLToPath — the import
    // is there for future test cases that need the reverse
    // conversion (a caller passing a filesystem path in).
    void fileURLToPath;
  });
});

describe("loadHostComponent — isolation gates", () => {
  it("throws AdapterError for target: wasm", async () => {
    stubFetch({ ...validManifest, target: "wasm" });
    await expect(
      loadHostComponent("https://example.test/wasmos-extension.json", tmp),
    ).rejects.toBeInstanceOf(AdapterError);
  });
});

describe("loadHostComponent — portable-wasm isolation (Phase-3)", () => {
  it("falls back to trusted-realm import + surfaces the artifact URL", async () => {
    const extPath = join(tmp, "fixture-ext.mjs");
    writeFileSync(
      extPath,
      `export const buffer = [];
export function write(level, message) {
  buffer.push({ level, message });
}
`,
      "utf-8",
    );
    // Simulate a componentize-js-produced sibling artifact so the
    // loader has something to surface as wasmArtifact — the file
    // does not have to be a real wasm binary; the loader treats
    // portable.artifact as an opaque URL pointer.
    const artifactPath = join(tmp, "extension.component.wasm");
    writeFileSync(artifactPath, new Uint8Array([0x00, 0x61, 0x73, 0x6d]));
    stubFetch({
      ...validManifest,
      isolation: "portable-wasm",
      portable: {
        wit: "./wit",
        output: "./extension.component.wasm",
        artifact: "./extension.component.wasm",
      },
    });
    const baseUrl = pathToFileURL(`${tmp}/`).href;
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      baseUrl,
    );
    expect(component.implementation.kind).toBe("host");
    if (component.implementation.kind === "host") {
      expect(component.implementation.execution).toBe("trusted-realm");
    }
    expect(component.wasmArtifact).toBeDefined();
    expect(component.wasmArtifact?.href).toBe(
      `${baseUrl}extension.component.wasm`,
    );
  });

  it("loads a portable-wasm manifest without an artifact field", async () => {
    // A manifest that declares portable-wasm but hasn't been through
    // `pack:portable` yet: the JS still loads (browser realm), the
    // wasmArtifact stays undefined.
    const extPath = join(tmp, "fixture-ext.mjs");
    writeFileSync(
      extPath,
      `export function write(level, message) { void level; void message; }
`,
      "utf-8",
    );
    stubFetch({
      ...validManifest,
      isolation: "portable-wasm",
      portable: { wit: "./wit" },
    });
    const baseUrl = pathToFileURL(`${tmp}/`).href;
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      baseUrl,
    );
    expect(component.implementation.kind).toBe("host");
    expect(component.wasmArtifact).toBeUndefined();
  });

  it("routes to the worker fallback when portable.browserFallback is 'worker'", async () => {
    const pair = makeFakeWorkerPair();
    const worker = installFakeWorker(pair, async () => ({
      write(_level: string, _message: string): void {},
    }));
    stubFetch({
      ...validManifest,
      isolation: "portable-wasm",
      portable: {
        wit: "./wit",
        browserFallback: "worker",
      },
    });
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      tmp,
      { workerFactory: () => worker },
    );
    expect(component.implementation.kind).toBe("host");
    if (component.implementation.kind === "host") {
      expect(component.implementation.execution).toBe("worker");
    }
  });

  it("UnsupportedIsolationError.phaseLandingIn stays queryable for legacy callers", () => {
    // No path constructs it in Phase-3, but the class is retained so
    // pre-Phase-3 catch blocks still type-check. Verify the shape.
    const err = new UnsupportedIsolationError("portable-wasm");
    expect(err.phaseLandingIn).toBe("phase-3");
    expect(err.mode).toBe("portable-wasm");
  });
});

// Worker-mode fake: a pair of ports where the parent-facing side
// is what `loadHostComponent` sees, and the worker-facing side
// runs `runWorkerDispatcher` in-process. Modeled after MessagePort
// semantics — messages posted before a listener is attached are
// buffered and flushed when a listener attaches. That way the
// simulated worker can post `ready` from inside its factory
// without racing the parent's ready-listener attachment.
function makeFakeWorkerPair(): {
  parent: WorkerLike;
  workerSelf: WorkerSelfLike;
  terminated: () => number;
} {
  const parentListeners = new Set<(ev: MessageEvent) => void>();
  const workerListeners = new Set<(ev: MessageEvent) => void>();
  const parentBuffer: unknown[] = [];
  const workerBuffer: unknown[] = [];
  let terminatedCount = 0;

  const dispatchToParent = (data: unknown): void => {
    if (parentListeners.size === 0) {
      parentBuffer.push(data);
      return;
    }
    for (const listener of [...parentListeners]) {
      listener({ data } as MessageEvent);
    }
  };
  const dispatchToWorker = (data: unknown): void => {
    if (workerListeners.size === 0) {
      workerBuffer.push(data);
      return;
    }
    for (const listener of [...workerListeners]) {
      listener({ data } as MessageEvent);
    }
  };
  const flushToParent = (): void => {
    if (parentListeners.size === 0) return;
    while (parentBuffer.length > 0) {
      const data = parentBuffer.shift();
      for (const listener of [...parentListeners]) {
        listener({ data } as MessageEvent);
      }
    }
  };
  const flushToWorker = (): void => {
    if (workerListeners.size === 0) return;
    while (workerBuffer.length > 0) {
      const data = workerBuffer.shift();
      for (const listener of [...workerListeners]) {
        listener({ data } as MessageEvent);
      }
    }
  };

  const parent: WorkerLike = {
    postMessage(data) {
      queueMicrotask(() => dispatchToWorker(data));
    },
    addEventListener(_type, handler) {
      parentListeners.add(handler);
      queueMicrotask(flushToParent);
    },
    removeEventListener(_type, handler) {
      parentListeners.delete(handler);
    },
    terminate() {
      terminatedCount += 1;
      parentListeners.clear();
      workerListeners.clear();
      parentBuffer.length = 0;
      workerBuffer.length = 0;
    },
  };

  const workerSelf: WorkerSelfLike = {
    postMessage(data) {
      queueMicrotask(() => dispatchToParent(data));
    },
    addEventListener(_type, handler) {
      workerListeners.add(handler);
      queueMicrotask(flushToWorker);
    },
    removeEventListener(_type, handler) {
      workerListeners.delete(handler);
    },
  };

  return { parent, workerSelf, terminated: () => terminatedCount };
}

// Wait long enough for the message-channel microtasks + the
// bootstrap handshake dance to settle. Each queued postMessage
// hops one microtask, so a few flushes cover a full round-trip.
async function flushMicrotasks(): Promise<void> {
  for (let i = 0; i < 8; i++) {
    await Promise.resolve();
  }
}

const workerManifest = { ...validManifest, isolation: "worker" as const };

// Factory helper: install the bootstrap-listener + ready-emit
// dance a real `worker/bootstrap.js` would do, then return the
// parent-side `WorkerLike`. Emitting `ready` from inside the
// factory (via `queueMicrotask`) mirrors the real ordering — the
// worker becomes alive AFTER the parent has attached its ready
// listener, not before.
function installFakeWorker(
  pair: ReturnType<typeof makeFakeWorkerPair>,
  loadModule: (entrypoint: string) => Promise<object>,
): WorkerLike {
  const workerListener = (event: MessageEvent): void => {
    if (!isWorkerBootstrap(event.data)) return;
    pair.workerSelf.removeEventListener("message", workerListener);
    runWorkerDispatcher({
      entrypoint: event.data.entrypoint,
      world: event.data.world,
      self: pair.workerSelf,
      loadModule,
    });
  };
  pair.workerSelf.addEventListener("message", workerListener);
  queueMicrotask(() =>
    pair.workerSelf.postMessage({ kind: HANDSHAKE_KIND }),
  );
  return pair.parent;
}

describe("loadHostComponent — worker isolation happy path", () => {
  it("wires a worker-backed adapter that round-trips invokes", async () => {
    const pair = makeFakeWorkerPair();
    const entries: Array<{ level: string; message: string }> = [];
    const worker = installFakeWorker(pair, async () => ({
      write(level: string, message: string): number {
        entries.push({ level, message });
        return entries.length;
      },
    }));

    stubFetch(workerManifest);
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      tmp,
      { workerFactory: () => worker },
    );
    expect(component.implementation.kind).toBe("host");
    if (component.implementation.kind === "host") {
      expect(component.implementation.execution).toBe("worker");
      expect(component.implementation.world).toBe(
        "wasmos:log/log-implementer@0.1.0",
      );
    }
    const result = await component.adapter.invoke("write", [
      "info",
      "from worker",
    ]);
    expect(result).toBe(1);
    await flushMicrotasks();
    expect(entries).toEqual([{ level: "info", message: "from worker" }]);
  });

  it("propagates worker-side adapter errors through the proxy", async () => {
    const pair = makeFakeWorkerPair();
    const worker = installFakeWorker(pair, async () => ({
      write(_level: string, _message: string): void {
        /* satisfies arity, never invoked cleanly in this test */
      },
    }));
    stubFetch(workerManifest);
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      tmp,
      { workerFactory: () => worker },
    );
    await expect(
      component.adapter.invoke("write", ["invalid-level", "x"]),
    ).rejects.toBeInstanceOf(WorkerAdapterError);
  });

  it("resolves the entrypoint URL relative to entrypointBase for the bootstrap frame", async () => {
    const pair = makeFakeWorkerPair();
    let capturedEntrypoint = "";
    const workerListener = (event: MessageEvent): void => {
      if (!isWorkerBootstrap(event.data)) return;
      capturedEntrypoint = event.data.entrypoint;
      pair.workerSelf.removeEventListener("message", workerListener);
      runWorkerDispatcher({
        entrypoint: event.data.entrypoint,
        world: event.data.world,
        self: pair.workerSelf,
        loadModule: async () => ({
          write(_l: string, _m: string): void {},
        }),
      });
    };
    pair.workerSelf.addEventListener("message", workerListener);
    queueMicrotask(() =>
      pair.workerSelf.postMessage({ kind: HANDSHAKE_KIND }),
    );

    stubFetch({ ...workerManifest, entrypoint: "./ext.mjs" });
    const baseUrl = pathToFileURL(`${tmp}/`).href;
    await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      baseUrl,
      { workerFactory: () => pair.parent },
    );
    // The entrypoint the worker sees should be the fully-resolved
    // file:// URL — the loader does the join, not the worker.
    expect(capturedEntrypoint).toBe(`${baseUrl}ext.mjs`);
    // Reference BOOTSTRAP_KIND so the import stays live even if
    // future tests don't need it directly.
    expect(BOOTSTRAP_KIND).toBe("bootstrap");
  });
});

// D-019 cross-worker capability granting — the loader threads a
// `grants` map through the bootstrap frame and constructs a
// WorkerProxy configured to handle reverse-invoke frames from the
// worker. The tests below fake the whole round-trip: parent posts
// invoke, the in-process "worker" module calls the injected
// capability, the loader's proxy routes the reverse-invoke to the
// granted adapter.
describe("loadHostComponent — worker isolation with capability grants", () => {
  it("forwards grants to the worker via the bootstrap frame and dispatches reverse-invokes", async () => {
    const pair = makeFakeWorkerPair();
    const audit: string[] = [];
    let capturedBootstrap: unknown = null;

    const workerListener = (event: MessageEvent): void => {
      const data = event.data;
      if (!isWorkerBootstrap(data)) return;
      capturedBootstrap = data;
      pair.workerSelf.removeEventListener("message", workerListener);
      runWorkerDispatcher({
        entrypoint: data.entrypoint,
        world: data.world,
        self: pair.workerSelf,
        capabilities: data.capabilities,
        loadModule: async () => ({
          createExtension(ctx: {
            capabilities: Record<
              string,
              Record<string, (...args: unknown[]) => Promise<unknown>>
            >;
          }) {
            return {
              async write(level: string, message: string): Promise<number> {
                await ctx.capabilities["wasmos:log/audit-sink@0.1.0"]!.sink(
                  `[${level}] ${message}`,
                );
                return 42;
              },
            };
          },
        }),
      });
    };
    pair.workerSelf.addEventListener("message", workerListener);
    queueMicrotask(() => pair.workerSelf.postMessage({ kind: HANDSHAKE_KIND }));

    const auditAdapter = {
      world: "wasmos:log/audit-sink@0.1.0",
      interfaceId: "wasmos:log/audit-sink@0.1.0",
      methods: { sink: (entry: string): void => void audit.push(entry) },
      invoke(method: string, args: readonly unknown[]): unknown {
        expect(method).toBe("sink");
        audit.push(args[0] as string);
        return undefined;
      },
    };

    stubFetch({
      ...workerManifest,
      world: "wasmos:log/log-with-audit@0.1.0",
    });
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      tmp,
      {
        workerFactory: () => pair.parent,
        grants: new Map([["wasmos:log/audit-sink@0.1.0", auditAdapter]]),
      },
    );
    // The bootstrap frame carried the descriptor for the grant.
    expect(capturedBootstrap).toMatchObject({
      capabilities: [
        { interface: "wasmos:log/audit-sink@0.1.0", methods: ["sink"] },
      ],
    });
    // Invoke `write` — the extension reverses through to the
    // granted audit sink and the parent-side adapter records
    // the entry.
    const result = await component.adapter.invoke("write", ["info", "hello"]);
    expect(result).toBe(42);
    await flushMicrotasks();
    expect(audit).toEqual(["[info] hello"]);
  });

  it("omits the capabilities field from bootstrap when no grants are supplied", async () => {
    const pair = makeFakeWorkerPair();
    let captured: unknown = null;
    const workerListener = (event: MessageEvent): void => {
      const data = event.data;
      if (!isWorkerBootstrap(data)) return;
      captured = data;
      pair.workerSelf.removeEventListener("message", workerListener);
      runWorkerDispatcher({
        entrypoint: data.entrypoint,
        world: data.world,
        self: pair.workerSelf,
        loadModule: async () => ({
          write(_level: string, _message: string): void {},
        }),
      });
    };
    pair.workerSelf.addEventListener("message", workerListener);
    queueMicrotask(() => pair.workerSelf.postMessage({ kind: HANDSHAKE_KIND }));

    stubFetch(workerManifest);
    await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      tmp,
      { workerFactory: () => pair.parent },
    );
    // No `capabilities` field on the bootstrap message — Phase-2
    // backwards-compatible shape.
    expect(captured).toBeDefined();
    expect(
      (captured as Record<string, unknown>)["capabilities"],
    ).toBeUndefined();
  });

  it("propagates a parent-side capability error back to the worker's write", async () => {
    const pair = makeFakeWorkerPair();
    const workerListener = (event: MessageEvent): void => {
      const data = event.data;
      if (!isWorkerBootstrap(data)) return;
      pair.workerSelf.removeEventListener("message", workerListener);
      runWorkerDispatcher({
        entrypoint: data.entrypoint,
        world: data.world,
        self: pair.workerSelf,
        capabilities: data.capabilities,
        loadModule: async () => ({
          createExtension(ctx: {
            capabilities: Record<
              string,
              Record<string, (...args: unknown[]) => Promise<unknown>>
            >;
          }) {
            return {
              async write(level: string, message: string): Promise<void> {
                // Delegate to the audit sink; if the sink rejects,
                // the write rejects too.
                await ctx.capabilities["wasmos:log/audit-sink@0.1.0"]!.sink(
                  `[${level}] ${message}`,
                );
              },
            };
          },
        }),
      });
    };
    pair.workerSelf.addEventListener("message", workerListener);
    queueMicrotask(() => pair.workerSelf.postMessage({ kind: HANDSHAKE_KIND }));

    const auditAdapter = {
      world: "wasmos:log/audit-sink@0.1.0",
      interfaceId: "wasmos:log/audit-sink@0.1.0",
      methods: { sink: (_entry: string): void => undefined },
      invoke(): unknown {
        throw new TypeError("audit disk full");
      },
    };

    stubFetch({
      ...workerManifest,
      world: "wasmos:log/log-with-audit@0.1.0",
    });
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      tmp,
      {
        workerFactory: () => pair.parent,
        grants: new Map([["wasmos:log/audit-sink@0.1.0", auditAdapter]]),
      },
    );
    await expect(
      component.adapter.invoke("write", ["info", "boom"]),
    ).rejects.toBeInstanceOf(WorkerAdapterError);
    await expect(
      component.adapter.invoke("info" as never, ["info", "b"]),
    ).rejects.toBeDefined();
  });
});

describe("loadHostComponent — worker bootstrap failures", () => {
  it("throws WorkerBootstrapTimeoutError when the worker never sends ready", async () => {
    const pair = makeFakeWorkerPair();
    // Do NOT post `ready`. The loader should time out and reject.
    stubFetch(workerManifest);
    await expect(
      loadHostComponent(
        "https://example.test/wasmos-extension.json",
        tmp,
        { workerFactory: () => pair.parent, bootstrapTimeoutMs: 25 },
      ),
    ).rejects.toBeInstanceOf(WorkerBootstrapTimeoutError);
    expect(pair.terminated()).toBe(1);
  });

  it("throws when workerFactory itself throws", async () => {
    stubFetch(workerManifest);
    await expect(
      loadHostComponent("https://example.test/wasmos-extension.json", tmp, {
        workerFactory: () => {
          throw new Error("cannot construct worker");
        },
      }),
    ).rejects.toThrow(/cannot construct worker/);
  });

  it("throws with a clear message when no workerFactory + no globalThis.Worker", async () => {
    stubFetch(workerManifest);
    const g = globalThis as unknown as { Worker?: unknown };
    const priorWorker = g.Worker;
    delete g.Worker;
    try {
      await expect(
        loadHostComponent("https://example.test/wasmos-extension.json", tmp),
      ).rejects.toThrow(/no globalThis\.Worker/);
    } finally {
      if (priorWorker !== undefined) g.Worker = priorWorker;
    }
  });
});

// D-019 Phase-4 JSPI opt-in — the loader wraps a trusted-realm or
// worker HostAdapter with `createJspiAdapter` when the caller
// passes `jspi: true` AND `jspiAvailable()` returns true. When JSPI
// is unavailable, the loader logs via `logMessage` (default
// console.warn) and returns the plain adapter. Portable-wasm mode
// ignores `jspi: true` with a warning — componentize-js has its
// own async model. All Node + happy-dom environments ship no real
// JSPI; the tests install a mock Suspending / promising pair on
// `globalThis.WebAssembly` and remove it afterwards.

interface WATestable {
  Suspending?: unknown;
  promising?: unknown;
}

function installJspiMock(): void {
  const wa = (globalThis as { WebAssembly?: WATestable }).WebAssembly!;
  wa.Suspending = function SuspendingCtor(fn: unknown) {
    return { __suspending: true, __wrapped: fn };
  } as unknown as WATestable["Suspending"];
  (wa.Suspending as { __mock?: boolean }).__mock = true;
  wa.promising = function promising() {} as unknown as WATestable["promising"];
  (wa.promising as { __mock?: boolean }).__mock = true;
}

function uninstallJspiMock(): void {
  const wa = (globalThis as { WebAssembly?: WATestable }).WebAssembly!;
  delete wa.Suspending;
  delete wa.promising;
}

describe("loadHostComponent — jspi: true opt-in", () => {
  afterEach(() => {
    // Sweep any test-installed JSPI mocks.
    const wa = (globalThis as { WebAssembly?: WATestable }).WebAssembly;
    if (wa === undefined) return;
    if (typeof wa.Suspending === "function" && (wa.Suspending as { __mock?: unknown }).__mock) {
      delete wa.Suspending;
    }
    if (typeof wa.promising === "function" && (wa.promising as { __mock?: unknown }).__mock) {
      delete wa.promising;
    }
  });

  it("wraps a trusted-realm adapter with JSPI when the browser exposes it", async () => {
    installJspiMock();
    const extPath = join(tmp, "fixture-ext.mjs");
    writeFileSync(
      extPath,
      `export function write(level, message) { void level; void message; }\n`,
      "utf-8",
    );
    stubFetch(validManifest);
    const baseUrl = pathToFileURL(`${tmp}/`).href;
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      baseUrl,
      { jspi: true },
    );
    expect(component.jspi).toBe(true);
    // JspiAdapter carries the `jspi:true` discriminant + a
    // `suspendingImports` field callers plug into WebAssembly.instantiate.
    const adapter = component.adapter as unknown as {
      jspi?: unknown;
      suspendingImports?: Record<string, unknown>;
    };
    expect(adapter.jspi).toBe(true);
    expect(adapter.suspendingImports).toBeDefined();
    expect(Object.keys(adapter.suspendingImports!)).toContain("write");
  });

  it("falls back silent-with-warning when JSPI is unavailable at load time", async () => {
    // Do not install the mock — the loader should probe, fail, log, and fall through.
    const extPath = join(tmp, "fixture-ext.mjs");
    writeFileSync(
      extPath,
      `export function write(level, message) { void level; void message; }\n`,
      "utf-8",
    );
    stubFetch(validManifest);
    const baseUrl = pathToFileURL(`${tmp}/`).href;
    const messages: string[] = [];
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      baseUrl,
      { jspi: true, logMessage: (m) => messages.push(m) },
    );
    expect(component.jspi).toBe(false);
    // Plain adapter, no `.jspi` discriminant.
    const adapter = component.adapter as unknown as { jspi?: unknown };
    expect(adapter.jspi).toBeUndefined();
    // The fallback logged exactly once, mentioning JSPI + the fallback framing.
    expect(messages.length).toBe(1);
    expect(messages[0]).toMatch(/JSPI/);
    expect(messages[0]).toMatch(/fall/i);
  });

  it("leaves the adapter plain when jspi is not requested even if JSPI is available", async () => {
    installJspiMock();
    const extPath = join(tmp, "fixture-ext.mjs");
    writeFileSync(
      extPath,
      `export function write(level, message) { void level; void message; }\n`,
      "utf-8",
    );
    stubFetch(validManifest);
    const baseUrl = pathToFileURL(`${tmp}/`).href;
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      baseUrl,
    );
    expect(component.jspi).toBe(false);
    const adapter = component.adapter as unknown as { jspi?: unknown };
    expect(adapter.jspi).toBeUndefined();
  });

  it("wraps a worker-mode adapter with JSPI when the browser exposes it", async () => {
    installJspiMock();
    const pair = makeFakeWorkerPair();
    const worker = installFakeWorker(pair, async () => ({
      write(_level: string, _message: string): number {
        return 1;
      },
    }));
    stubFetch(workerManifest);
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      tmp,
      { workerFactory: () => worker, jspi: true },
    );
    expect(component.jspi).toBe(true);
    const adapter = component.adapter as unknown as {
      jspi?: unknown;
      suspendingImports?: Record<string, unknown>;
    };
    expect(adapter.jspi).toBe(true);
    expect(adapter.suspendingImports).toBeDefined();
    // The proxy still round-trips invokes through the JSPI facade.
    const result = await component.adapter.invoke("write", ["info", "via jspi"]);
    expect(result).toBe(1);
  });

  it("ignores jspi: true under isolation:portable-wasm and logs the reason", async () => {
    installJspiMock();
    const extPath = join(tmp, "fixture-ext.mjs");
    writeFileSync(
      extPath,
      `export function write(level, message) { void level; void message; }\n`,
      "utf-8",
    );
    stubFetch({
      ...validManifest,
      isolation: "portable-wasm",
      portable: { wit: "./wit" },
    });
    const baseUrl = pathToFileURL(`${tmp}/`).href;
    const messages: string[] = [];
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      baseUrl,
      { jspi: true, logMessage: (m) => messages.push(m) },
    );
    expect(component.jspi).toBe(false);
    expect(messages.length).toBeGreaterThan(0);
    // The warning mentions the portable-wasm rationale.
    expect(messages.some((m) => /portable-wasm/.test(m))).toBe(true);
  });
});

// W2 (2026-08-10) — real portable-wasm instantiation via the
// runtime-guest driver. The loader takes this lane when the manifest
// carries both `portable.artifact` + `portable.bindings` OR when the
// caller supplies test hooks (`options.portable.driver` and/or
// `options.portable.bindingsModule`). These tests exercise the whole
// pipeline against a stub driver + a fake bindings module so no real
// wasm binary is needed — the shape of the lane is what matters.
describe("loadHostComponent — portable-wasm runtime-guest lane (W2)", () => {
  // Track every driver call so assertions can walk the pipeline.
  interface RecordedCall {
    kind: "parseComponent" | "registerHostProvider" | "registerRouter" | "instantiateWithImports" | "callExport";
    data: unknown;
  }

  function makeRecordingDriver(
    exportHandler?: (name: string, argFrame: Uint8Array) => Uint8Array,
  ): PortableWasmDriver & { calls: RecordedCall[]; providers: Map<string, number> } {
    const calls: RecordedCall[] = [];
    const providers = new Map<string, number>();
    let nextComponentHandle = 100;
    let nextProviderHandle = 1;
    let nextInstanceHandle = 500;
    return {
      calls,
      providers,
      parseComponent(bytes) {
        calls.push({
          kind: "parseComponent",
          data: { byteLength: (bytes as Uint8Array).byteLength },
        });
        return nextComponentHandle++;
      },
      registerHostProvider(interfaceName, funcCount) {
        const handle = nextProviderHandle++;
        providers.set(interfaceName, handle);
        calls.push({
          kind: "registerHostProvider",
          data: { interfaceName, funcCount, handle },
        });
        return handle;
      },
      registerRouter(providerHandle, _callback) {
        calls.push({ kind: "registerRouter", data: { providerHandle } });
      },
      instantiateWithImports(componentHandle, imports) {
        const handle = nextInstanceHandle++;
        calls.push({
          kind: "instantiateWithImports",
          data: { componentHandle, imports: [...imports], handle },
        });
        return handle;
      },
      callExport(instanceHandle, exportName, argFrame) {
        const frame =
          argFrame instanceof Uint8Array ? argFrame : new Uint8Array(argFrame);
        calls.push({
          kind: "callExport",
          data: { instanceHandle, exportName, argFrameLen: frame.byteLength },
        });
        return exportHandler ? exportHandler(exportName, frame) : new Uint8Array(0);
      },
    };
  }

  // A fake bindings module that satisfies PortableWasmBindingsModule
  // by registering a single provider per interface and returning a
  // hand-crafted api object with a `write(level, message)` method
  // matching the `wasmos:log/log@0.1.0` shape. Records every write
  // through the shared `sink` array so the test asserts on it.
  function makeLogBindingsModule(sink: Array<{ level: string; message: string }>): PortableWasmBindingsModule {
    return {
      registerHostProviders(driver, impls) {
        const handles: Record<string, number> = {};
        for (const iface of Object.keys(impls)) {
          handles[iface] = driver.registerHostProvider(iface, 0);
        }
        return handles;
      },
      bindRuntimeGuest(_driver, _instanceHandle) {
        return {
          "wasmos:log/log@0.1.0": {
            write(level: string, message: string): void {
              sink.push({ level, message });
            },
          },
        };
      },
    };
  }

  it("boots via the runtime-guest driver when driver+bindings are supplied", async () => {
    stubFetch({
      ...validManifest,
      isolation: "portable-wasm",
      portable: { wit: "./wit", artifact: "./ext.wasm", bindings: "./ext.mjs" },
    });
    const sink: Array<{ level: string; message: string }> = [];
    const driver = makeRecordingDriver();
    const bindings = makeLogBindingsModule(sink);
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      pathToFileURL(`${tmp}/`).href,
      {
        portable: {
          driver,
          bindingsModule: bindings,
          componentBytes: new Uint8Array([0x00, 0x61, 0x73, 0x6d]),
        },
      },
    );
    // The implementation carries the new W2 execution mode.
    expect(component.implementation.kind).toBe("host");
    if (component.implementation.kind === "host") {
      expect(component.implementation.execution).toBe("portable-wasm");
      expect(component.implementation.world).toBe(
        "wasmos:log/log-implementer@0.1.0",
      );
    }
    // Adapter surface reflects the emitted interface (log-implementer
    // exports `wasmos:log/log@0.1.0`) — the world-descriptor lookup
    // steered us to the right key on the api object.
    expect(component.adapter.interfaceId).toBe("wasmos:log/log@0.1.0");
    expect(Object.keys(component.adapter.methods)).toEqual(["write"]);
    component.adapter.invoke("write", ["info", "hello via runtime-guest"]);
    expect(sink).toEqual([{ level: "info", message: "hello via runtime-guest" }]);
    // The driver saw the expected pipeline calls in order.
    const kinds = driver.calls.map((c) => c.kind);
    expect(kinds[0]).toBe("parseComponent");
    expect(kinds).toContain("instantiateWithImports");
    // jspi wrapping is explicitly disabled for portable-wasm.
    expect(component.jspi).toBe(false);
  });

  it("triggers real-instantiation via manifest artifact+bindings alone", async () => {
    // Write a bindings module ES module to the tmp dir so the loader
    // resolves it against entrypointBase. Also fake the wasm artifact
    // so the componentBytes fetch succeeds through the file:// path.
    const wasmPath = join(tmp, "ext.wasm");
    writeFileSync(wasmPath, new Uint8Array([0x00, 0x61, 0x73, 0x6d]));
    const bindingsPath = join(tmp, "ext-bindings.mjs");
    // The bindings module records into a global so the test can read
    // it back after the loader finishes. Keeps the module truly
    // side-effect free from a static-analysis point of view.
    writeFileSync(
      bindingsPath,
      `globalThis.__W2_SINK__ = [];
export function registerHostProviders(driver, impls) {
  const handles = {};
  for (const iface of Object.keys(impls)) {
    handles[iface] = driver.registerHostProvider(iface, 0);
  }
  return handles;
}
export function bindRuntimeGuest(_driver, _instanceHandle) {
  return {
    "wasmos:log/log@0.1.0": {
      write(level, message) { globalThis.__W2_SINK__.push({ level, message }); },
    },
  };
}
`,
      "utf-8",
    );
    stubFetch({
      ...validManifest,
      isolation: "portable-wasm",
      portable: { wit: "./wit", artifact: "./ext.wasm", bindings: "./ext-bindings.mjs" },
    });
    const driver = makeRecordingDriver();
    const g = globalThis as unknown as { __W2_SINK__?: Array<{ level: string; message: string }> };
    g.__W2_SINK__ = [];
    const baseUrl = pathToFileURL(`${tmp}/`).href;
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      baseUrl,
      { portable: { driver } },
    );
    // The wasm artifact URL bubbled through untouched.
    expect(component.wasmArtifact?.href).toBe(`${baseUrl}ext.wasm`);
    // The driver received the file:// bytes.
    const parse = driver.calls.find((c) => c.kind === "parseComponent");
    expect(parse).toBeDefined();
    expect((parse!.data as { byteLength: number }).byteLength).toBe(4);
    component.adapter.invoke("write", ["error", "wired end-to-end"]);
    expect(g.__W2_SINK__).toEqual([{ level: "error", message: "wired end-to-end" }]);
    delete g.__W2_SINK__;
  });

  it("throws PortableWasmBootError if bindings module lacks required exports", async () => {
    stubFetch({
      ...validManifest,
      isolation: "portable-wasm",
      portable: { wit: "./wit", artifact: "./ext.wasm", bindings: "./ext.mjs" },
    });
    const driver = makeRecordingDriver();
    // Cast so we can hand in an object that violates the type.
    const badBindings = {
      registerHostProviders: undefined,
      bindRuntimeGuest: undefined,
    } as unknown as PortableWasmBindingsModule;
    await expect(
      loadHostComponent(
        "https://example.test/wasmos-extension.json",
        pathToFileURL(`${tmp}/`).href,
        {
          portable: {
            driver,
            bindingsModule: badBindings,
            componentBytes: new Uint8Array([0x00, 0x61, 0x73, 0x6d]),
          },
        },
      ),
    ).rejects.toBeInstanceOf(PortableWasmBootError);
  });

  it("falls back to trusted-realm when manifest lacks artifact+bindings", async () => {
    // Same shape as the pre-W2 fall-through test — this proves the
    // legacy lane still works when the manifest is unpacked.
    const extPath = join(tmp, "fixture-ext.mjs");
    writeFileSync(
      extPath,
      `export function write(level, message) { void level; void message; }\n`,
      "utf-8",
    );
    stubFetch({
      ...validManifest,
      isolation: "portable-wasm",
      portable: { wit: "./wit" },
    });
    const baseUrl = pathToFileURL(`${tmp}/`).href;
    const component = await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      baseUrl,
    );
    expect(component.implementation.kind).toBe("host");
    if (component.implementation.kind === "host") {
      // Legacy fallback → trusted-realm.
      expect(component.implementation.execution).toBe("trusted-realm");
    }
  });

  it("wraps a runtime-guest failure at instantiate in a PortableWasmBootError", async () => {
    stubFetch({
      ...validManifest,
      isolation: "portable-wasm",
      portable: { wit: "./wit", artifact: "./ext.wasm", bindings: "./ext.mjs" },
    });
    const driver: PortableWasmDriver = {
      parseComponent: () => 42,
      registerHostProvider: () => 1,
      registerRouter: () => {},
      instantiateWithImports: () => {
        throw new Error("instantiate blew up");
      },
      callExport: () => new Uint8Array(0),
    };
    const sink: Array<{ level: string; message: string }> = [];
    const bindings = makeLogBindingsModule(sink);
    await expect(
      loadHostComponent(
        "https://example.test/wasmos-extension.json",
        pathToFileURL(`${tmp}/`).href,
        {
          portable: {
            driver,
            bindingsModule: bindings,
            componentBytes: new Uint8Array([0x00, 0x61, 0x73, 0x6d]),
          },
        },
      ),
    ).rejects.toBeInstanceOf(PortableWasmBootError);
  });

  it("wraps a bindRuntimeGuest api missing the expected interface", async () => {
    stubFetch({
      ...validManifest,
      isolation: "portable-wasm",
      portable: { wit: "./wit", artifact: "./ext.wasm", bindings: "./ext.mjs" },
    });
    const driver = makeRecordingDriver();
    const bindings: PortableWasmBindingsModule = {
      registerHostProviders: () => ({}),
      bindRuntimeGuest: () => ({}),
    };
    await expect(
      loadHostComponent(
        "https://example.test/wasmos-extension.json",
        pathToFileURL(`${tmp}/`).href,
        {
          portable: {
            driver,
            bindingsModule: bindings,
            componentBytes: new Uint8Array([0x00, 0x61, 0x73, 0x6d]),
          },
        },
      ),
    ).rejects.toBeInstanceOf(PortableWasmBootError);
  });

  it("routes host impls through registerHostProviders", async () => {
    stubFetch({
      ...validManifest,
      isolation: "portable-wasm",
      portable: { wit: "./wit", artifact: "./ext.wasm", bindings: "./ext.mjs" },
    });
    const driver = makeRecordingDriver();
    const sink: Array<{ level: string; message: string }> = [];
    const bindings = makeLogBindingsModule(sink);
    await loadHostComponent(
      "https://example.test/wasmos-extension.json",
      pathToFileURL(`${tmp}/`).href,
      {
        portable: {
          driver,
          bindingsModule: bindings,
          componentBytes: new Uint8Array([0x00, 0x61, 0x73, 0x6d]),
          hostImpls: {
            "wasmos:log/audit-sink@0.1.0": { sink: () => undefined },
          },
        },
      },
    );
    // The recording driver saw one host provider registered — the
    // caller-supplied audit-sink — since the stub driver hook
    // suppresses the default WASI set.
    const providers = driver.calls.filter(
      (c) => c.kind === "registerHostProvider",
    );
    const registered = providers.map(
      (c) => (c.data as { interfaceName: string }).interfaceName,
    );
    expect(registered).toContain("wasmos:log/audit-sink@0.1.0");
  });

  it("exports a stable default WASI interface list", () => {
    // Documented default surface consumers can pin against.
    expect(DEFAULT_PORTABLE_WASI_INTERFACES.length).toBeGreaterThan(10);
    // Frozen so callers can't mutate the shared list.
    expect(Object.isFrozen(DEFAULT_PORTABLE_WASI_INTERFACES)).toBe(true);
    // Tag matches the current componentize-js 0.22 baseline. Update
    // in lockstep with a componentize-js version bump; consumers who
    // override via `options.portable.wasiInterfaces` are not
    // affected either way.
    expect(
      DEFAULT_PORTABLE_WASI_INTERFACES.every((iface) => iface.endsWith("@0.2.10")),
    ).toBe(true);
    // wasi:http/* is intentionally included even for extensions that
    // don't fetch — componentize-js compiles it in regardless.
    expect(
      DEFAULT_PORTABLE_WASI_INTERFACES.some((iface) => iface.startsWith("wasi:http/")),
    ).toBe(true);
  });
});
