// D-019 Phase-2 worker-side dispatcher.
//
// Runs INSIDE the Worker. Imports the extension module, validates
// it against the target world (via `createHostAdapter` — the same
// shape check the trusted-realm path performs), and dispatches
// inbound `WorkerRequest` frames to the wrapped module's methods.
// Replies are `WorkerResponse` frames posted back on the same
// message channel.
//
// The dispatcher deliberately does NOT emit the `ready` handshake
// itself — the sibling `bootstrap.ts` module posts `ready` on load,
// before it has parsed the parent's `bootstrap` instruction. That
// keeps the "worker is alive" signal on a separate concern from the
// "dispatcher is wired against world X" transition: a bootstrap
// timeout on the parent surfaces distinctly from a dispatcher
// initialisation error.

import { createHostAdapter } from "../adapter.js";
import type { WorkerCapabilityContext } from "./context.js";
import {
  ERROR_KIND,
  INVOKE_PARENT_KIND,
  isWorkerRequest,
  isWorkerReverseResponse,
  OK_KIND,
  type WorkerCapabilityDescriptor,
  type WorkerResponse,
  type WorkerReverseRequest,
} from "./envelope.js";

/**
 * Minimal surface the dispatcher uses on its `self`-like host. A
 * browser Worker's `self` global satisfies this (it exposes
 * `postMessage` + `addEventListener` per the WorkerGlobalScope
 * shape); a Node `worker_threads` MessagePort satisfies it too via
 * its EventTarget mixin. Tests inject a MessageChannel port so the
 * dispatcher can be exercised without spawning a real worker.
 */
export interface WorkerSelfLike {
  postMessage(data: unknown): void;
  addEventListener(
    type: "message",
    handler: (event: MessageEvent) => void,
  ): void;
  removeEventListener(
    type: "message",
    handler: (event: MessageEvent) => void,
  ): void;
}

/**
 * Options `runWorkerDispatcher` accepts. `entrypoint` + `world` are
 * the values the bootstrap layer forwarded from the parent's
 * `WorkerBootstrap` message. `self` defaults to `globalThis` (which
 * IS the Worker's `self` when running under a browser Worker); tests
 * inject a fake port. `loadModule` is a test seam — production code
 * lets the dispatcher's own `import(entrypoint)` do the work; tests
 * supply a pre-loaded module so the dispatcher can be exercised
 * without a real filesystem / URL fetch round-trip.
 *
 * `capabilities` (D-019 cross-worker capability granting, shipped
 * 2026-08-07) lists the interfaces the parent granted at bootstrap
 * time. The dispatcher constructs one proxy per descriptor, exposes
 * the combined map to the extension via
 * `self.__wasmos_capabilities` AND (when the extension exports a
 * `createExtension(context)` factory) passes `{ capabilities }` as
 * the factory argument. Absent / empty produces no reverse-invoke
 * surface — the dispatcher still runs, the extension simply has
 * no capabilities to invoke back through.
 *
 * `reverseInvokeTimeoutMs` bounds how long a pending reverse-invoke
 * waits for its correlated `WorkerReverseResponse` before rejecting.
 * Defaults to 5000 ms — long enough for a parent under load, short
 * enough that a hung parent surfaces as a bounded failure rather
 * than a leak in the pending-reverse table.
 *
 * `reverseIdGenerator` is a test seam so the reverse-invoke id
 * sequence stays deterministic under vitest.
 */
export interface DispatcherOptions {
  readonly entrypoint: string;
  readonly world: string;
  readonly self?: WorkerSelfLike;
  readonly loadModule?: (entrypoint: string) => Promise<object>;
  readonly capabilities?: readonly WorkerCapabilityDescriptor[];
  readonly reverseInvokeTimeoutMs?: number;
  readonly reverseIdGenerator?: () => string;
}

/**
 * Re-exported here so a consumer of the dispatcher (a Node
 * bootstrap wrapper, an in-process test rig) can construct or
 * assert on the context shape without a second import from the
 * sibling `./context` module. The canonical definition lives in
 * `./context.ts` — that is the module the extension source itself
 * imports from.
 */
export type { WorkerCapabilityContext };

/**
 * The `self`-shape the dispatcher stamps its capability context
 * onto so an extension that cannot use the `createExtension`
 * factory (a module authored as a bare `export function write(...)`
 * with no factory hook) can still reach the granted capabilities.
 * Read the context via `getWorkerCapabilities()` — the accessor
 * hides the global lookup so the extension source stays a plain
 * import from `@wasmos/host-component/worker/context`.
 */
interface CapabilityHost {
  __wasmos_capabilities?: WorkerCapabilityContext;
}

/**
 * A handle to a running dispatcher. Tests can call `dispose()` to
 * detach the listener without terminating the whole worker — useful
 * for exercising bootstrap-then-swap flows on a single port pair.
 * Production callers do not typically hold onto this; the worker's
 * lifetime IS the dispatcher's lifetime.
 */
export interface DispatcherHandle {
  dispose(): void;
}

/**
 * Wire the dispatcher against `self` and start listening for
 * `WorkerRequest` frames. Returns a handle whose `dispose()` removes
 * the message listener. Rejects (via a thrown promise) if the
 * entrypoint fails to import or the adapter fails to validate the
 * module — the bootstrap layer surfaces this back to the parent as
 * a boot-time error.
 *
 * The listener is intentionally NOT `async` — a dispatched call
 * that returns a promise is awaited via `.then()` chaining so a
 * long-running invoke does not block the next inbound frame from
 * being observed. Concurrent invokes are correlated by `id` on both
 * sides.
 */
export async function runWorkerDispatcher(
  options: DispatcherOptions,
): Promise<DispatcherHandle> {
  const { entrypoint, world } = options;
  const selfLike: WorkerSelfLike =
    options.self ?? (globalThis as unknown as WorkerSelfLike);
  const loadModule =
    options.loadModule ??
    (async (specifier: string): Promise<object> => {
      const imported = (await import(specifier)) as object;
      return imported;
    });
  const reverseTimeoutMs = options.reverseInvokeTimeoutMs ?? 5000;
  const nextReverseId = options.reverseIdGenerator ?? defaultReverseIdGen();

  // Reverse-invoke pending table. Keyed by the id the dispatcher
  // generated for each outbound `WorkerReverseRequest`; each entry
  // parks resolve/reject + the timeout timer so a `dispose()` can
  // reject every hanging call at teardown.
  interface PendingReverse {
    readonly interface: string;
    readonly method: string;
    readonly resolve: (value: unknown) => void;
    readonly reject: (reason: unknown) => void;
    readonly timer: ReturnType<typeof setTimeout>;
  }
  const pendingReverse = new Map<string, PendingReverse>();
  // Declared early so both the capability proxy factory and the
  // dispose handle can short-circuit after teardown — the proxies
  // capture this via closure, so it must exist at build time.
  let disposed = false;

  const invokeParent = (
    interfaceId: string,
    method: string,
    args: readonly unknown[],
  ): Promise<unknown> => {
    if (disposed) {
      return Promise.reject(
        new Error(
          `worker capability invoke(${interfaceId}.${method}): dispatcher disposed`,
        ),
      );
    }
    const id = nextReverseId();
    return new Promise<unknown>((resolve, reject) => {
      const timer = setTimeout(() => {
        if (!pendingReverse.has(id)) return;
        pendingReverse.delete(id);
        reject(
          new Error(
            `worker capability invoke(${interfaceId}.${method}): parent did not reply within ${reverseTimeoutMs}ms`,
          ),
        );
      }, reverseTimeoutMs);
      pendingReverse.set(id, {
        interface: interfaceId,
        method,
        resolve,
        reject,
        timer,
      });
      const request: WorkerReverseRequest = {
        id,
        kind: INVOKE_PARENT_KIND,
        interface: interfaceId,
        method,
        args: [...args],
      };
      try {
        selfLike.postMessage(request);
      } catch (err) {
        clearTimeout(timer);
        pendingReverse.delete(id);
        const message =
          err instanceof Error
            ? err.message
            : `postMessage threw ${String(err)}`;
        reject(
          new Error(
            `worker capability invoke(${interfaceId}.${method}): ${message}`,
          ),
        );
      }
    });
  };

  // Build the capabilities context BEFORE the module import so the
  // extension's `createExtension(context)` factory can capture the
  // proxies at construction time. The context is also stamped onto
  // the worker's `self` global so a module that skips the factory
  // (a bare `export function write(...)` shape) can reach it via
  // `getWorkerCapabilities()` (`./context.ts`).
  const context = buildCapabilityContext(
    options.capabilities ?? [],
    (descriptor, method) =>
      (...args: unknown[]): Promise<unknown> =>
        invokeParent(descriptor, method, args),
  );
  (selfLike as unknown as CapabilityHost).__wasmos_capabilities = context;

  const module = await loadModule(entrypoint);
  // Give the extension a chance to consume the context via a
  // `createExtension(context)` factory. When present, the factory's
  // return value REPLACES the module for adapter-shape validation
  // — the factory can compose its own methods around the granted
  // capabilities and expose exactly the WIT surface the adapter
  // expects. When absent, the module itself is validated (Phase-2
  // behaviour preserved for extensions that don't use capabilities).
  const factory = (module as Record<string, unknown>)["createExtension"];
  const extensionSurface: object =
    typeof factory === "function"
      ? ((factory as (ctx: WorkerCapabilityContext) => object)(context) ??
        module)
      : module;
  const adapter = createHostAdapter(extensionSurface, world);

  const listener = (event: MessageEvent): void => {
    const data = event.data;
    // Reverse-invoke reply — route to the pending-reverse table
    // BEFORE the request path so a reply that arrives while the
    // parent is also sending an invoke does not race the request
    // dispatch. The kinds are disjoint so the two branches never
    // both match the same frame.
    if (isWorkerReverseResponse(data)) {
      const entry = pendingReverse.get(data.id);
      if (entry === undefined) {
        // Reply for an unknown reverse-invoke id — either the
        // timeout already fired or the dispatcher was disposed.
        // Drop the reply; the pending table is authoritative.
        return;
      }
      pendingReverse.delete(data.id);
      clearTimeout(entry.timer);
      if (data.kind === "ok-parent") {
        entry.resolve(data.value);
      } else {
        const err = new Error(
          `capability ${entry.interface}.${entry.method} failed: ${data.message}`,
        );
        err.name = data.name;
        entry.reject(err);
      }
      return;
    }
    if (!isWorkerRequest(data)) {
      // Silently drop any non-invoke frame — the sibling `kind`
      // discriminator lets bootstrap/handshake traffic share the
      // channel without corrupting RPC dispatch. A malformed frame
      // with `kind: 'invoke'` but missing `id`/`method`/`args` is
      // also dropped: without an `id` we cannot reply anyway.
      return;
    }
    // Route to the adapter. Each invoke resolves to a response
    // frame; a synchronous throw and an async rejection both flow
    // through the same reply path.
    Promise.resolve()
      .then(() => adapter.invoke(data.method, data.args))
      .then(
        (value): void => {
          const reply: WorkerResponse = {
            id: data.id,
            kind: OK_KIND,
            value,
          };
          selfLike.postMessage(reply);
        },
        (err: unknown): void => {
          const message =
            err instanceof Error
              ? err.message
              : typeof err === "string"
                ? err
                : `unknown error: ${String(err)}`;
          const name = err instanceof Error ? err.name : "Error";
          const reply: WorkerResponse = {
            id: data.id,
            kind: ERROR_KIND,
            message,
            name,
          };
          selfLike.postMessage(reply);
        },
      );
  };

  selfLike.addEventListener("message", listener);

  return Object.freeze({
    dispose(): void {
      if (disposed) return;
      disposed = true;
      selfLike.removeEventListener("message", listener);
      // Reject every pending reverse-invoke so an extension
      // awaiting a capability call does not hang past teardown.
      for (const [id, entry] of pendingReverse) {
        clearTimeout(entry.timer);
        entry.reject(
          new Error(
            `worker capability invoke(${entry.interface}.${entry.method}): dispatcher disposed while request ${id} was in flight`,
          ),
        );
      }
      pendingReverse.clear();
      // Detach the capability context from the worker global on
      // dispose so a subsequent dispatcher on the same `self`
      // starts with a clean slate. Guarded because production code
      // usually holds ONE dispatcher for the worker's lifetime and
      // the property may have been overwritten by an intervening
      // reboot.
      const host = selfLike as unknown as CapabilityHost;
      if (host.__wasmos_capabilities === context) {
        delete host.__wasmos_capabilities;
      }
    },
  });
}

/**
 * Build a capability context from the descriptor list the parent
 * sent at bootstrap time. Each descriptor becomes one entry in the
 * top-level map keyed by interface id; each method name on the
 * descriptor becomes a proxy function that forwards through
 * `makeProxy`. Descriptors with duplicate interface ids are
 * merged; duplicate methods within a single interface are
 * last-writer-wins (which is a config error the loader should have
 * rejected — the dispatcher does not re-validate).
 */
function buildCapabilityContext(
  descriptors: readonly WorkerCapabilityDescriptor[],
  makeProxy: (
    interfaceId: string,
    method: string,
  ) => (...args: unknown[]) => Promise<unknown>,
): WorkerCapabilityContext {
  const capabilities: Record<
    string,
    Record<string, (...args: unknown[]) => Promise<unknown>>
  > = {};
  for (const descriptor of descriptors) {
    const bucket = capabilities[descriptor.interface] ?? {};
    for (const method of descriptor.methods) {
      bucket[method] = makeProxy(descriptor.interface, method);
    }
    capabilities[descriptor.interface] = bucket;
  }
  // Freeze both layers so an extension cannot mutate the surface
  // it received (adding a method that has no corresponding
  // parent-side implementation, for example — that call would
  // reject with `no such method` on the parent, but freezing the
  // surface makes the failure surface at authoring time instead).
  for (const key of Object.keys(capabilities)) {
    Object.freeze(capabilities[key]);
  }
  return Object.freeze({
    capabilities: Object.freeze(capabilities),
  });
}

function defaultReverseIdGen(): () => string {
  let n = 0;
  return () => {
    n += 1;
    return `wc-${n}`;
  };
}
