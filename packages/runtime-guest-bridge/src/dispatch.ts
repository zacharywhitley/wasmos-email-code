/**
 * Method dispatch primitives.
 *
 * The W1a runtime-guest emitter inlines full encode/decode
 * machinery into every generated `.mjs`, so most consumers never call
 * a dispatch primitive from this package directly — they call the
 * emitter-generated bind functions instead. This module exposes two
 * escape hatches that live outside that generated surface:
 *
 *   1. {@link buildImportBindings} — normalises the `{ [iface]:
 *      providerHandle }` map that `registerHostProviders` returns into
 *      the array shape `driver.instantiateWithImports` accepts. The
 *      transform is a two-line map, but factoring it here keeps the
 *      naming consistent across the codebase and gives typechecking
 *      teeth to a shape mismatch that would otherwise surface as a
 *      cryptic runtime error deep in the runtime-guest.
 *
 *   2. {@link makeStubDriver} — a fully in-memory driver test-double
 *      that speaks the RuntimeGuestDriver protocol without a real
 *      wasm boot. Consumers use it to exercise emitter-generated
 *      bindings under vitest; the bridge's own integration tests use
 *      it against W1a snapshot fixtures to catch surface-shape
 *      regressions early.
 */

import type {
  ProviderRouter,
  RuntimeGuestDriver,
  RuntimeImportBinding,
} from "./driver-types.js";

/**
 * Turn the `{ [iface]: providerHandle }` map returned by the
 * emitter's `registerHostProviders(driver, impls)` into the
 * `ReadonlyArray<RuntimeImportBinding>` shape
 * `driver.instantiateWithImports(componentHandle, ...)` accepts.
 */
export function buildImportBindings(
  handles: Readonly<Record<string, number>>,
): RuntimeImportBinding[] {
  return Object.entries(handles).map(([interfaceName, providerHandle]) => ({
    interfaceName,
    providerHandle,
  }));
}

/**
 * Stub driver that records every provider registration and export
 * call, and dispatches export calls to callbacks the test wires up.
 * Not a wasm executor — the runtime-guest's own semantics are the
 * subject of the wasm-cm crate's tests, not this package's.
 *
 * The stub deliberately mirrors the sync-shaped `RuntimeGuestDriver`
 * (not the JSPI variant). W1c's boot-to-real-wasm work handles the
 * async lane end-to-end; nothing at the bridge layer is async-shaped.
 */
export interface StubDriver extends RuntimeGuestDriver {
  /** Providers registered during the test, in insertion order. */
  readonly registeredProviders: ReadonlyArray<StubRegisteredProvider>;
  /** Router callbacks bound during the test, keyed by provider handle. */
  readonly routers: ReadonlyMap<number, ProviderRouter>;
  /**
   * Every `callExport(instanceHandle, name, argFrame)` invocation the
   * emitter routed through the driver, oldest first. Argument frames
   * are captured as-is (no copy) — the emitter is expected to
   * produce a fresh `Uint8Array` on every call.
   */
  readonly exportCalls: ReadonlyArray<StubExportCall>;
  /**
   * Wire an export-name handler. The stub calls this on every
   * matching `callExport` and returns whatever the handler produces.
   * A handler may inspect / decode `argFrame` and return an encoded
   * result frame; the bridge's tests use this to assert on the
   * exact byte-frame the emitter produced for a typed call.
   */
  onExport(
    exportName: string,
    handler: (argFrame: Uint8Array) => Uint8Array,
  ): void;
  /** Reset every recording buffer + handler; keep registrations. */
  resetHistory(): void;
}

/** Recorded provider registration entry. */
export interface StubRegisteredProvider {
  interfaceName: string;
  funcCount: number;
  handle: number;
}

/** Recorded export-call entry. */
export interface StubExportCall {
  instanceHandle: number;
  exportName: string;
  argFrame: Uint8Array;
}

const EMPTY_FRAME = new Uint8Array(0);

/**
 * Instantiate a fresh {@link StubDriver}. The optional
 * {@link StubDriverOptions.defaultExport} lets callers set a
 * catch-all handler for exports they don't care to name explicitly
 * (returns an empty frame by default).
 */
export interface StubDriverOptions {
  defaultExport?: (call: StubExportCall) => Uint8Array;
}

export function makeStubDriver(options?: StubDriverOptions): StubDriver {
  const registeredProviders: StubRegisteredProvider[] = [];
  const routers = new Map<number, ProviderRouter>();
  const exportHandlers = new Map<string, (frame: Uint8Array) => Uint8Array>();
  const exportCalls: StubExportCall[] = [];
  let nextProviderHandle = 1;
  let nextComponentHandle = 100;
  let nextInstanceHandle = 1000;

  const driver: StubDriver = {
    registeredProviders,
    routers,
    exportCalls,

    registerHostProvider(interfaceName, funcCount) {
      const handle = nextProviderHandle++;
      registeredProviders.push({ interfaceName, funcCount, handle });
      return handle;
    },

    registerRouter(providerHandle, callback) {
      if (!Number.isInteger(providerHandle) || providerHandle <= 0) {
        throw new TypeError(
          `stub-driver: registerRouter given non-provider handle ${providerHandle}`,
        );
      }
      routers.set(providerHandle, callback);
    },

    parseComponent(_bytes) {
      return nextComponentHandle++;
    },

    instantiateWithImports(_componentHandle, _imports) {
      return nextInstanceHandle++;
    },

    callExport(instanceHandle, exportName, argFrame) {
      const frame = argFrame instanceof Uint8Array
        ? argFrame
        : new Uint8Array(argFrame);
      const call: StubExportCall = { instanceHandle, exportName, argFrame: frame };
      exportCalls.push(call);
      const named = exportHandlers.get(exportName);
      if (named) return named(frame);
      if (options?.defaultExport) return options.defaultExport(call);
      return EMPTY_FRAME;
    },

    onExport(exportName, handler) {
      exportHandlers.set(exportName, handler);
    },

    resetHistory() {
      exportCalls.length = 0;
      exportHandlers.clear();
    },
  };

  return driver;
}
