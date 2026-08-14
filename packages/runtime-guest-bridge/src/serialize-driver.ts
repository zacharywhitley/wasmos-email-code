/**
 * `serializeDriverCallExport` — the raw-driver escape hatch for the
 * per-instance `callExport` promise chain. See
 * `@wasmos/sdk`'s `LiveInstance.callChain` (packages/sdk/src/
 * instantiate.ts §"Serialize concurrent callExport") for the reference
 * abstraction — this helper is the shape consumers use when they drive
 * the runtime-guest driver directly instead of routing through
 * {@link LiveInstance}.
 *
 * The pattern:
 *
 *   const rawCallExport = driver.callExport.bind(driver);
 *   let callChain: Promise<unknown> = Promise.resolve();
 *   driver.callExport = (h, name, argFrame) => {
 *     const run = () => rawCallExport(h, name, argFrame);
 *     const next = callChain.then(run, run);
 *     callChain = next.catch(() => undefined);
 *     return next;
 *   };
 *
 * had been open-coded twice (dataset-ducklink at 2934fe0, host-component
 * at 008c774 / 3d80e7c) with identical semantics. Factoring it here
 * makes the pattern discoverable and removes the boilerplate.
 *
 * The lesson from nl2 ("callChain belongs on the abstraction that owns
 * the driver, not on the driver itself") still holds — this helper does
 * not create an abstraction, it just wraps the raw driver method in
 * place. Callers install it AFTER `instantiateWithImports` and BEFORE
 * whatever concurrent-driven surface (`bindRuntimeGuest`,
 * `wrapEmittedDatabase`, etc.) they expose to the outside world, so the
 * linear boot sequence stays on the raw driver method and never observes
 * a Promise-wrapped return shape it did not sign up for.
 */

import type { RuntimeGuestDriver } from "./driver-types.js";

/**
 * Minimal structural shape {@link serializeDriverCallExport} needs. The
 * exported bridge {@link RuntimeGuestDriver} pins `callExport` to the
 * sync `Uint8Array` return; wasmos-browser's `AnyRuntimeGuestDriver`
 * union widens it to `Uint8Array | Promise<Uint8Array>` under JSPI. The
 * helper accepts either without importing from the sibling package.
 *
 * Kept package-internal (not exported from `index.ts`) — consumers pass
 * whichever concrete driver type they already have; TypeScript's
 * structural typing widens the return to the union automatically.
 */
export interface SerializableCallExportDriver {
  callExport(
    instanceHandle: number,
    exportName: string,
    argFrame: Uint8Array | ArrayBuffer,
  ): Uint8Array | Promise<Uint8Array>;
}

/**
 * Sentinel property planted on a wrapped `callExport` so a repeat
 * install on the same driver is a no-op instead of stacking a second
 * chain around the first. Using a `Symbol` (not a string key) keeps the
 * marker out of `for-in` / `Object.keys` / structured-clone paths that
 * inspect driver objects.
 */
const SERIALIZED_MARKER: unique symbol = Symbol.for(
  "@wasmos/runtime-guest-bridge/serialize-driver.installed",
);

interface SerializedCallExport {
  [SERIALIZED_MARKER]?: true;
}

/**
 * Install a per-instance promise chain around `driver.callExport` so
 * concurrent callers under JSPI mode don't trip wasm-cm's
 * cross-instance-nesting guard.
 *
 * Under JSPI mode the underlying export is
 * `WebAssembly.promising`-wrapped, so a call that suspends on a host
 * callback (WASI I/O, allocator hop, ...) yields the JS event loop; a
 * second caller entering `callExport` while the first is still parked
 * trips wasm-cm's cross-instance-nesting guard
 * (`ReentrancyGuard::try_enter` in `crates/wasmcm-runtime/src/
 * reentrancy.rs`) and rejects with
 * `reentry into instance #N rejected (cross-instance-nesting)`.
 *
 * Idempotent within a single driver instance — safe to call once per
 * driver after boot. A repeat call on the same wrapped `callExport`
 * short-circuits so the queue never nests inside itself.
 *
 * **Install-site guidance.** Prefer to install AFTER
 * `driver.instantiateWithImports` and BEFORE whatever emitted-bindings
 * or wrapper surface exposes concurrent callers to the outside world
 * (`bindRuntimeGuest`, ducklink's `wrapEmittedDatabase`, ...). Per nl2's
 * lesson — the boot sequence doesn't need the microtask hop; the
 * concurrent-driven surface does. The emitted runtime-guest bindings
 * look up `driver.callExport` dynamically on each dispatch (member
 * expression, not captured local), so post-boot installation still
 * catches every subsequent invocation.
 *
 * Sync `Uint8Array` returns are preserved as-is under sync-mode drivers
 * (the wrapper always returns the Promise from the chain, but the chain
 * resolves synchronously in the microtask queue when the underlying
 * call is synchronous, and callers of the JSPI-union `AnyRuntimeGuestDriver`
 * already handle `await` uniformly).
 *
 * The `driver` mutation is in-place — matches the two reference
 * consumers' shape and lets the emitted bindings pick up the wrapped
 * `callExport` on their next dynamic lookup without re-plumbing the
 * driver reference through every call site.
 *
 * See `@wasmos/sdk`'s `LiveInstance.callChain` (packages/sdk/src/
 * instantiate.ts §"Serialize concurrent callExport") for the reference
 * abstraction — {@link serializeDriverCallExport} is the raw-driver
 * escape hatch for consumers that don't route through
 * {@link LiveInstance}.
 */
export function serializeDriverCallExport(
  driver: RuntimeGuestDriver | SerializableCallExportDriver,
): void {
  const target = driver as SerializableCallExportDriver;
  const existing = target.callExport as
    | SerializableCallExportDriver["callExport"] & SerializedCallExport
    | undefined;
  if (existing && existing[SERIALIZED_MARKER] === true) {
    // Already wrapped on this driver — stacking a second chain around
    // the first would double the microtask latency without changing
    // semantics, and would break the sentinel-based idempotency for
    // any future wrap attempt.
    return;
  }

  const rawCallExport = target.callExport.bind(target);
  let callChain: Promise<unknown> = Promise.resolve();

  const wrapped = ((
    instanceHandle: number,
    exportName: string,
    argFrame: Uint8Array | ArrayBuffer,
  ): Promise<Uint8Array> => {
    const run = (): Uint8Array | Promise<Uint8Array> =>
      rawCallExport(instanceHandle, exportName, argFrame);
    // Chain off the previous link — success or failure. `.catch`
    // swallows the rejection so a failed callExport doesn't
    // permanently poison the queue for later callers.
    const next = callChain.then(run, run);
    callChain = next.catch(() => undefined);
    return next;
  }) as SerializableCallExportDriver["callExport"] & SerializedCallExport;
  wrapped[SERIALIZED_MARKER] = true;

  target.callExport = wrapped;
}
