// D-019 cross-worker capability-granting accessor.
//
// A one-import module the extension author uses to reach the
// capability proxies the dispatcher stamped onto the worker's `self`
// global at bootstrap. Kept in its own module so an extension that
// does NOT use capabilities does not need to import the dispatcher's
// full surface, and so the accessor's return shape is a stable
// contract independent of the dispatcher's internal wiring.
//
// Usage inside an extension module:
//
//     import { getWorkerCapabilities } from
//         "@wasmos/host-component/worker/context";
//
//     export function write(level, message) {
//         const caps = getWorkerCapabilities();
//         caps.capabilities["wasmos:log/audit-sink@0.1.0"]
//             .sink(`[${level}] ${message}`);
//     }
//
// A `createExtension(context)` factory receives the same context
// as its first argument — accessing via `getWorkerCapabilities()`
// is the seam for extensions authored as bare top-level exports
// (no factory hook). Both styles reach the SAME context object;
// the accessor is the fallback when the factory shape is
// inconvenient.

/**
 * Snapshot of the granted capability surface. `capabilities` is a
 * per-interface map whose leaves are proxy functions the extension
 * calls to invoke a granted capability back through the
 * reverse-invoke wire. Mirrors the `WorkerCapabilityContext` shape
 * the dispatcher builds — re-exported here as the extension-facing
 * type so downstream code depends on the CONTEXT contract, not the
 * dispatcher's internals.
 *
 * A capability method returns a promise that resolves with the
 * parent's granted adapter's return value, or rejects with an
 * `Error` whose `name` mirrors the parent-side error's origin (an
 * `AdapterError` from a bad argument, a `TypeError` from the
 * capability implementation throwing, etc.).
 */
export interface WorkerCapabilityContext {
  readonly capabilities: Readonly<
    Record<string, Record<string, (...args: unknown[]) => Promise<unknown>>>
  >;
}

interface CapabilityHost {
  __wasmos_capabilities?: WorkerCapabilityContext;
}

/**
 * Read the capability context the dispatcher stamped onto the
 * worker's `self` global. Returns an empty context (no
 * capabilities) if the dispatcher has not stamped one yet — a
 * caller that needs to guard on capability presence checks the
 * `capabilities` map keys, not the accessor's return value.
 *
 * The accessor deliberately reads from `globalThis` at call time
 * rather than at module-init time: an extension module that top-
 * level imports this file BEFORE the dispatcher installs the
 * context would otherwise capture an undefined reference. Reading
 * at call time gives the extension the freedom to call
 * `getWorkerCapabilities()` from inside `createExtension` or from
 * inside a per-invocation method — either shape works.
 */
export function getWorkerCapabilities(): WorkerCapabilityContext {
  const host = globalThis as unknown as CapabilityHost;
  const context = host.__wasmos_capabilities;
  if (context !== undefined) return context;
  // Absent context — return an empty surface so an extension that
  // defensively reads `caps.capabilities[...]` gets `undefined`
  // (its own guard) rather than a crash on `undefined.capabilities`.
  return Object.freeze({ capabilities: Object.freeze({}) });
}
