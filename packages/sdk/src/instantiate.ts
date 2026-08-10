// Bridge between the runtime-guest driver and our public surface.
//
// Consolidates onto `@tegmentum/wasmos-browser` (the extracted
// wasm-cm runtime-guest boot scaffold): the SDK no longer maintains
// its own loader shim, jco path, or hand-rolled `WasmosBrowserModule`
// facade — it consumes `bootComponentGuest` directly and layers only
// the SDK-specific concerns (interface-name prefix, per-instance call
// serialisation, pre-empt bypass, TRACE-ring diagnostic, shutdown
// coordination) on top of the returned driver.
//
// See docs/vela-wasmos-browser-runtime.md for the landing plan.

import type {
  AnyRuntimeGuestDriver,
  ComponentGuestAnyBoot,
} from "@tegmentum/wasmos-browser";
import {
  bootComponentGuest,
  jspiAvailable,
  readRuntimeGuestBytes,
} from "@tegmentum/wasmos-browser";

export { jspiAvailable };

/**
 * The runtime-guest driver surface {@link LiveInstance} consumes.
 *
 * Structurally identical to `@tegmentum/wasmos-browser`'s
 * {@link AnyRuntimeGuestDriver} plus the `streamRead` / `streamIsClosed`
 * helpers the loader's driver class implements at runtime but which
 * predate the current wasmos-browser `.d.mts` publish — the type
 * intersection here bridges that gap without waiting on an upstream
 * declaration bump.
 */
export type Driver = AnyRuntimeGuestDriver & {
  streamRead(instanceHandle: number, streamHandle: number, max: number): Uint8Array;
  streamIsClosed(instanceHandle: number, streamHandle: number): boolean;
};

/**
 * Result of {@link bootAndLoad}. Mirrors the wasmos-browser
 * {@link ComponentGuestAnyBoot} shape (fresh runtime-guest boot bundle
 * + parsed component + instance handle) plus the boot bundle's
 * `shutdown()` hook — `wasmos-browser`'s `installShutdownOnBundle`
 * bolts one on unconditionally, so the option-typed field here is a
 * concession to older boot bundles rather than a live variant.
 */
export type BootResult = ComponentGuestAnyBoot & {
  shutdown?: () => { ok: boolean; exportRc: number | null; trapped?: boolean };
};

/**
 * Pre-empt call class (D-009 follow-up). Mirrors wasm-cm's
 * `PreemptClass` from `crates/wasmcm-runtime/src/reentrancy.rs` at
 * 66c0bdc — the SDK-side classifier keeps parity with the runtime's
 * so a caller can request preempt semantics explicitly and reason
 * about which dispatch path a name will take.
 *
 * - `Normal` — the default. `callExport` queues through
 *   {@link LiveInstance} `callChain` so wasm-cm's cross-instance-
 *   nesting guard never sees concurrent entries.
 * - `Preempt` — bypass the SDK's `callChain` and dispatch immediately;
 *   wasm-cm's own guard also bypasses its `contains` check for names
 *   classified as preempt (byte-exact `cancel-` prefix on the leaf
 *   method / function name).
 */
export type PreemptClass = "normal" | "preempt";

/**
 * Classify an export by its leaf function/method name. Mirrors
 * `PreemptClass::for_export_name` from wasm-cm 66c0bdc: any name
 * whose leaf portion starts with the byte prefix `cancel-` is
 * classified {@link PreemptClass} `preempt`.
 *
 * `leafName` is the name portion the SDK caller writes — the WIT
 * function name for {@link LiveInstance#callTopLevel} or the method
 * name for {@link LiveInstance#callMethod}. The interface/resource
 * prefix the SDK later prepends does not enter the classification;
 * only the leaf byte-prefix matters, matching the "verifiable at
 * boot" property D-009 relies on for the prefix-only shape.
 */
export function classifyExport(leafName: string): PreemptClass {
  return leafName.startsWith("cancel-") ? "preempt" : "normal";
}

/**
 * Options for the {@link LiveInstance} `callTopLevel` / `callMethod`
 * family. Callers that need to force a dispatch class regardless of
 * name pass `preempt` explicitly; omitted or `undefined` falls back
 * to {@link classifyExport}.
 */
export interface CallExportOptions {
  preempt?: PreemptClass;
}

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
  // Boot-bundle teardown hook — populated when the underlying
  // wasmos-browser boot bundle exposes `shutdown()`. Invoked by
  // {@link LiveInstance#shutdown}. Older bundles (predating the
  // wit-js-bindgen `feat/shutdown-boot-bundle` landing) leave this
  // `undefined`; shutdown then falls back to the pre-refactor
  // drop-refs behaviour.
  private readonly bootShutdown?: BootResult["shutdown"];
  private shutdownCalled = false;
  // Serialize concurrent callExport invocations — wasm-cm's
  // cross-instance-nesting guard rejects re-entry into the same
  // instance while another call_export is on the stack. Under
  // React StrictMode's effect double-invoke (D-005) the first
  // effect's async work outlives its cleanup, so a second effect
  // can start a callExport while the first's is still in flight.
  // Queueing behind a single promise chain avoids the race
  // without changing call semantics.
  //
  // Pre-empt bypass (D-009 follow-up): wasm-cm 66c0bdc landed the
  // pre-empt call class — an export name classified as
  // {@link PreemptClass.Preempt} (byte-exact `cancel-` prefix)
  // bypasses the same-instance guard's `contains` check at
  // dispatch. That unblocks the "no leaked patches" full-cancel
  // contract D-009 documented as gated on a wasm-cm change. On
  // the SDK side we mirror the classifier ({@link classifyExport})
  // and route preempt calls AROUND `callChain` — a preempt call
  // that queues behind an in-flight `command()` would still
  // arrive too late for the guest to stop writing patches, which
  // is exactly the leak {@link ViewConnection#cancel}'s
  // `awaitGuestCancel` option needs to close. Non-preempt calls
  // stay serialised as before.
  private callChain: Promise<unknown> = Promise.resolve();

  constructor(
    driver: Driver,
    instanceHandle: number,
    interfaceName: string,
    ex: WebAssembly.Exports,
    memory: WebAssembly.Memory,
    bootShutdown?: BootResult["shutdown"],
  ) {
    this.driver = driver;
    this.instanceHandle = instanceHandle;
    this.interfaceName = interfaceName;
    this.ex = ex;
    this.memory = memory;
    this.bootShutdown = bootShutdown;
  }

  /**
   * Best-effort graceful teardown. Drives the underlying boot
   * bundle's `shutdown()` — which in turn drives the runtime-guest's
   * `wasmcm_shutdown` export — releasing the wasm-side component /
   * instance / provider tables the guest was holding.
   *
   * Idempotent: repeat calls no-op. Also safe on older boot bundles
   * that predate the teardown API — those simply drop refs and rely
   * on `WebAssembly.Instance` GC, matching the pre-refactor
   * behaviour.
   *
   * Best-effort: any error from the boot bundle's shutdown is
   * swallowed here (the underlying loader already reports through
   * its return value). A browser tab-close hook must never be
   * blocked by a hung guest.
   */
  shutdown(): void {
    if (this.shutdownCalled) return;
    this.shutdownCalled = true;
    if (typeof this.bootShutdown === "function") {
      try {
        this.bootShutdown();
      } catch {
        // Swallow — the loader's shutdown already caught guest traps
        // and reported through its return value. Any throw here is a
        // JS-side loader bug we do not want to propagate through a
        // teardown path.
      }
    }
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
   * D-009 follow-up: dispatch a callExport that bypasses
   * {@link LiveInstance} `callChain`. Used for
   * {@link PreemptClass} `preempt`-classified exports (today,
   * anything with a `cancel-` leaf-prefix) whose whole reason to
   * exist is interleaving with a still-executing outer call.
   * Wrapped in a `Promise.resolve()` so callers always see a
   * uniform `Promise<T>` regardless of whether the underlying
   * driver returned a value or a Promise synchronously.
   */
  private dispatchPreempt<T>(op: () => Promise<T> | T): Promise<T> {
    return Promise.resolve().then(op);
  }

  private route<T>(
    preempt: PreemptClass,
    op: () => Promise<T> | T,
  ): Promise<T> {
    return preempt === "preempt"
      ? this.dispatchPreempt(op)
      : this.serialize(async () => await op());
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
   *
   * Dispatch class is derived from `name` via {@link classifyExport}
   * unless `opts.preempt` overrides — see {@link PreemptClass} for
   * why cancel-prefixed exports skip the {@link LiveInstance}
   * `callChain` queue.
   */
  async callTopLevel(
    name: string,
    argFrame: Uint8Array,
    opts?: CallExportOptions,
  ): Promise<Uint8Array> {
    const preempt = opts?.preempt ?? classifyExport(name);
    return await this.route(preempt, () =>
      this.driver.callExport(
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
   *
   * Dispatch class is derived from `method` via {@link classifyExport}
   * unless `opts.preempt` overrides — see {@link PreemptClass} for
   * why cancel-prefixed methods skip the {@link LiveInstance}
   * `callChain` queue.
   */
  async callMethod(
    resource: string,
    method: string,
    argFrame: Uint8Array,
    opts?: CallExportOptions,
  ): Promise<Uint8Array> {
    const preempt = opts?.preempt ?? classifyExport(method);
    return await this.route(preempt, () =>
      this.driver.callExport(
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
 *
 * Delegates to `@tegmentum/wasmos-browser`'s `bootComponentGuest`, which
 * is the extracted wasm-cm runtime-guest boot scaffold — parsing +
 * instantiating the component's imports (empty for the browser-ui
 * world, which declares no host-side dependencies) is folded into that
 * one call rather than reimplemented here. The returned {@link LiveInstance}
 * wraps the driver with the SDK-specific interface prefix, dispatch
 * serialisation, and diagnostic surface.
 */
export async function bootAndLoad(opts: {
  runtimeGuestBytes: Uint8Array;
  componentBytes: Uint8Array;
  interfaceName: string;
}): Promise<{ boot: BootResult; live: LiveInstance }> {
  const bundle = (await bootComponentGuest(opts.componentBytes, {
    runtimeGuestBytes: opts.runtimeGuestBytes,
    jspi: "auto",
  })) as BootResult;
  // The wasmos-browser driver class implements streamRead/streamIsClosed
  // at runtime but its published `.d.mts` doesn't list them yet; the
  // cast is the seam that lines the runtime shape up with our
  // {@link Driver} type until the upstream declaration catches up.
  const driver = bundle.driver as Driver;
  const live = new LiveInstance(
    driver,
    bundle.instanceHandle,
    opts.interfaceName,
    bundle.ex,
    bundle.memory,
    bundle.shutdown,
  );
  return { boot: bundle, live };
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
 * Fetch the runtime-guest bytes from a URL.
 *
 * Browser path: delegates to `@tegmentum/wasmos-browser`'s
 * `readRuntimeGuestBytes` — the same fetch shape the wasmos-browser
 * boot scaffold uses internally, so behaviour stays lockstep with the
 * shared package's own conventions.
 *
 * Node path: when `url` is the default package specifier
 * ({@link DEFAULT_RUNTIME_GUEST_URL}) AND the runtime lacks `fetch`,
 * resolves the wasm blob through Node's package-exports mechanism
 * (`require.resolve`) so a Node-side smoke boot doesn't need a
 * hand-authored absolute path. Callers preferring a specific location
 * pass `runtimeGuestBytes` (or an alternate URL) directly to
 * {@link WasmOSInitOptions}.
 */
export async function fetchRuntimeGuestBytes(url: string): Promise<Uint8Array> {
  if (url === DEFAULT_RUNTIME_GUEST_URL && typeof fetch === "undefined") {
    // Node fallback — resolve the runtime-guest asset via the
    // `@tegmentum/wasmos-browser/runtime-guest.wasm` package export.
    // `createRequire(import.meta.url)` honours the package's
    // `exports` field, so this works regardless of how the sibling
    // repo is linked (file:, link:, or an installed copy).
    const { readFile } = await import("node:fs/promises");
    const { createRequire } = await import("node:module");
    const requireFn = createRequire(import.meta.url);
    const wasmPath = requireFn.resolve(
      "@tegmentum/wasmos-browser/runtime-guest.wasm",
    );
    return new Uint8Array(await readFile(wasmPath));
  }
  return await readRuntimeGuestBytes(url);
}
