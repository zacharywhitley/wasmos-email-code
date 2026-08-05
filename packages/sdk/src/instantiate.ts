// Bridge between the runtime-guest driver and our public surface.
//
// Boots @tegmentum/wasmos-browser's runtime-guest, fetches the counter
// component (or any component ident the caller provides), parses it,
// instantiates it, and returns a `LiveInstance` handle other modules
// use to drive `wasmos:ui/reactive-view@0.1.0#*` exports.

// @tegmentum/wasmos-browser ships no .d.ts; declare a minimal shape.
// The .mjs exports are stable enough to bind loosely.
type Driver = {
  parseComponent(bytes: Uint8Array): number;
  instantiateWithImports(
    componentHandle: number,
    imports: Array<{ interfaceName: string; providerHandle: number }>,
  ): Promise<number> | number;
  callExport(
    instanceHandle: number,
    name: string,
    argFrame: Uint8Array,
  ): Promise<Uint8Array> | Uint8Array;
  registerHostProvider(interfaceName: string, numFuncs: number): number;
  streamRead(instanceHandle: number, streamHandle: number, max: number): Uint8Array;
  streamIsClosed(instanceHandle: number, streamHandle: number): boolean;
  jspi: boolean;
};

type BootResult = {
  driver: Driver;
  ex: WebAssembly.Exports;
  instance: WebAssembly.Instance;
  memory: WebAssembly.Memory;
};

type WasmosBrowserModule = {
  bootRuntimeGuest(
    bytes: Uint8Array,
    options?: { jspi?: "auto" | boolean },
  ): Promise<BootResult>;
  bootRuntimeGuestFromUrl(
    url: string,
    options?: { jspi?: "auto" | boolean },
  ): Promise<BootResult>;
  jspiAvailable(): boolean;
};

// Cast the untyped module through `unknown` at the seam.
// eslint-disable-next-line @typescript-eslint/consistent-type-imports
import * as tegmentum from "@tegmentum/wasmos-browser";
const wasmos = tegmentum as unknown as WasmosBrowserModule;

export const { jspiAvailable } = wasmos;

/**
 * Live wasmos-runtime instance — one loaded component, one instance
 * handle, one component-name-scoped export namespace.
 */
export class LiveInstance {
  readonly instanceHandle: number;
  private readonly driver: Driver;
  private readonly interfaceName: string;
  private readonly ex: WebAssembly.Exports;
  private readonly memory: WebAssembly.Memory;
  // Serialize concurrent callExport invocations — wasm-cm's
  // cross-instance-nesting guard rejects re-entry into the same
  // instance while another call_export is on the stack. Under
  // React StrictMode's effect double-invoke (D-005) the first
  // effect's async work outlives its cleanup, so a second effect
  // can start a callExport while the first's is still in flight.
  // Queueing behind a single promise chain avoids the race
  // without changing call semantics.
  private callChain: Promise<unknown> = Promise.resolve();

  constructor(
    driver: Driver,
    instanceHandle: number,
    interfaceName: string,
    ex: WebAssembly.Exports,
    memory: WebAssembly.Memory,
  ) {
    this.driver = driver;
    this.instanceHandle = instanceHandle;
    this.interfaceName = interfaceName;
    this.ex = ex;
    this.memory = memory;
  }

  private serialize<T>(op: () => Promise<T>): Promise<T> {
    const next = this.callChain.then(op, op);
    // Track any resolution so subsequent serialize() calls chain
    // off the completed link, whether success or failure. `catch`
    // returns an already-resolved promise so a rejected op doesn't
    // permanently poison the chain.
    this.callChain = next.catch(() => undefined);
    return next;
  }

  /**
   * §15.9 diagnostic — dump wasm-cm's TRACE ring. Returns the raw
   * bytes the guest wrote to a scratch buffer via
   * `wasmcm_trace_dump`. Callers parse per the layout documented in
   * `wasm-cm/crates/wasmcm-runtime-guest/src/exports.rs`
   * (256 × 32-byte entries + trailing u32 monotonic cursor). Used
   * only by the browser spike; not part of the shipped public API.
   */
  dumpTrace(): Uint8Array {
    const alloc = this.ex["wasmcm_alloc"] as
      | ((size: number, align: number) => number)
      | undefined;
    const dump = this.ex["wasmcm_trace_dump"] as
      | ((ptr: number, len: number) => number)
      | undefined;
    if (typeof alloc !== "function" || typeof dump !== "function") {
      throw new Error(
        "runtime-guest is missing wasmcm_alloc or wasmcm_trace_dump exports",
      );
    }
    // 256 entries × 32 bytes + 4 bytes for the trailing cursor.
    const bufSize = 256 * 32 + 4;
    const ptr = alloc(bufSize, 1);
    if (ptr === 0) throw new Error("wasmcm_alloc returned 0");
    const written = dump(ptr, bufSize);
    // Copy — the underlying scratch may be reused after we return.
    const src = new Uint8Array(this.memory.buffer, ptr, written);
    const copy = new Uint8Array(src.length);
    copy.set(src);
    return copy;
  }

  /**
   * Invoke a top-level export on this instance. `name` is the WIT
   * function name (no interface prefix); this class prepends
   * `{interfaceName}#`.
   */
  async callTopLevel(name: string, argFrame: Uint8Array): Promise<Uint8Array> {
    return await this.serialize(async () =>
      await this.driver.callExport(
        this.instanceHandle,
        `${this.interfaceName}#${name}`,
        argFrame,
      ),
    );
  }

  /**
   * Invoke a method on a guest-exported resource. `resource` is the
   * WIT resource name; `method` is the method name. Prepends
   * `{interfaceName}#[method]{resource}.{method}` per canonical ABI.
   */
  async callMethod(
    resource: string,
    method: string,
    argFrame: Uint8Array,
  ): Promise<Uint8Array> {
    return await this.serialize(async () =>
      await this.driver.callExport(
        this.instanceHandle,
        `${this.interfaceName}#[method]${resource}.${method}`,
        argFrame,
      ),
    );
  }

  /**
   * Path B: drain up to `max` items from a lifted `stream<T>` reader
   * handle. Returns the raw value frame bytes (empty when no items
   * are buffered right now). Combine with `streamIsClosed` to know
   * when the writer has dropped and no more items are coming.
   */
  streamRead(streamHandle: number, max: number): Uint8Array {
    return this.driver.streamRead(this.instanceHandle, streamHandle, max);
  }

  /** Path B: writer dropped AND buffer empty on this reader handle. */
  streamIsClosed(streamHandle: number): boolean {
    return this.driver.streamIsClosed(this.instanceHandle, streamHandle);
  }

  /**
   * Drop a guest-exported resource handle. Corresponds to
   * `{interfaceName}#[resource-drop]{resource}`.
   */
  async dropResource(resource: string, handle: number): Promise<void> {
    // The drop export takes one own<T> handle; encode as a frame with
    // a single Own value.
    const { encodeFrame } = await import("@wasmos/codec");
    const frame = encodeFrame([{ tag: "own", handle }]);
    await this.serialize(async () =>
      await this.driver.callExport(
        this.instanceHandle,
        `${this.interfaceName}#[resource-drop]${resource}`,
        frame,
      ),
    );
  }
}

export type ComponentFetcher = (ident: string) => Promise<Uint8Array>;

/**
 * Boot the runtime-guest and load one component under `interfaceName`.
 * The counter is `wasmos:ui/reactive-view@0.1.0`; other guests would
 * use different interface names in the same slot.
 */
export async function bootAndLoad(opts: {
  runtimeGuestBytes: Uint8Array;
  componentBytes: Uint8Array;
  interfaceName: string;
}): Promise<{ boot: BootResult; live: LiveInstance }> {
  const boot = await wasmos.bootRuntimeGuest(opts.runtimeGuestBytes, {
    jspi: "auto",
  });
  const componentHandle = boot.driver.parseComponent(opts.componentBytes);
  const maybe = boot.driver.instantiateWithImports(componentHandle, []);
  const instanceHandle =
    typeof (maybe as Promise<number>).then === "function"
      ? await (maybe as Promise<number>)
      : (maybe as number);
  const live = new LiveInstance(
    boot.driver,
    instanceHandle,
    opts.interfaceName,
    boot.ex,
    boot.memory,
  );
  return { boot, live };
}

/**
 * Default component fetcher — resolves an `ident` to `/components/${ident}.component.wasm`
 * via `fetch`. Suitable for browser use; Node consumers pass their own
 * `componentFetcher` to `init()`.
 */
export function defaultComponentFetcher(): ComponentFetcher {
  return async (ident: string) => {
    const url = `/components/${ident}.component.wasm`;
    const res = await fetch(url);
    if (!res.ok) {
      throw new Error(
        `wasmos-browser: componentFetcher default failed to fetch ${url}: ${res.status}`,
      );
    }
    return new Uint8Array(await res.arrayBuffer());
  };
}

/**
 * Default runtime-guest URL — the wasm file shipped by
 * @tegmentum/wasmos-browser via its `./runtime-guest.wasm` export.
 * Bundlers resolve this to a hashed asset URL at build time.
 */
export const DEFAULT_RUNTIME_GUEST_URL =
  "@tegmentum/wasmos-browser/runtime-guest.wasm";

/**
 * Fetch the runtime-guest bytes from a URL (browser) or, in Node,
 * load them from the resolved package path if the URL is the default.
 */
export async function fetchRuntimeGuestBytes(url: string): Promise<Uint8Array> {
  if (url === DEFAULT_RUNTIME_GUEST_URL && typeof fetch === "undefined") {
    // Node path — resolve the package's own runtime-guest.wasm export
    // via `require.resolve`-style semantics without pulling `require`.
    const { readFile } = await import("node:fs/promises");
    const { fileURLToPath } = await import("node:url");
    const { dirname, resolve } = await import("node:path");
    // Best-effort: consumers wanting a specific location pass
    // `runtimeGuestUrl` explicitly. The example vite configs
    // (`examples/*/vite.config.mjs`) resolve the path themselves
    // and serve the bytes over HTTP.
    const here = dirname(fileURLToPath(import.meta.url));
    const wasm = resolve(
      here,
      "..",
      "..",
      "..",
      "..",
      "git",
      "wit-js-bindgen",
      "examples",
      "wasmos-browser",
      "runtime-guest",
      "wasmcm_runtime_guest.wasm",
    );
    return new Uint8Array(await readFile(wasm));
  }
  const res = await fetch(url);
  if (!res.ok) {
    throw new Error(
      `wasmos-browser: failed to fetch runtime-guest at ${url}: ${res.status}`,
    );
  }
  return new Uint8Array(await res.arrayBuffer());
}
