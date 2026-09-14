// D-019 Phase-2 parent-side worker proxy.
//
// Wraps a `Worker`-like object and returns a `HostAdapter`-shaped
// facade whose `invoke(method, args)` returns a `Promise<unknown>`
// resolved by a correlated `WorkerResponse` from the worker.
//
// The proxy owns the request-id generator, the pending-request
// table, and the message listener that dequeues responses. A
// disposed proxy (via `dispose()` or an underlying worker
// termination) rejects every in-flight promise so callers do not
// hang on a channel that will never reply again.

import type { HostAdapter } from "../adapter.js";
import {
  ERROR_KIND,
  ERROR_PARENT_KIND,
  INVOKE_KIND,
  isWorkerResponse,
  isWorkerReverseRequest,
  OK_KIND,
  OK_PARENT_KIND,
  type WorkerRequest,
  type WorkerReverseResponse,
} from "./envelope.js";

/**
 * Minimal parent-side `Worker`-like surface the proxy consumes. A
 * browser `Worker` satisfies this natively; a Node `worker_threads`
 * Worker satisfies it via a thin adapter (the example ships one).
 * A `MessagePort` also satisfies it, which is what the test suite
 * uses to exercise the proxy without spawning a real worker.
 */
export interface WorkerLike {
  postMessage(data: unknown): void;
  addEventListener(
    type: "message",
    handler: (event: MessageEvent) => void,
  ): void;
  removeEventListener(
    type: "message",
    handler: (event: MessageEvent) => void,
  ): void;
  terminate?(): void;
}

/**
 * Structured failure the proxy surfaces for any worker-mediated
 * failure — a dispatched invoke that returned an `error` frame, a
 * pending request whose worker was disposed, an invoke against a
 * proxy that was already disposed. Mirrors `AdapterError`'s shape
 * so a caller can treat both uniformly when the failure is
 * shape-related, and distinguish them by class when the failure was
 * transport-related.
 */
export class WorkerAdapterError extends Error {
  public override readonly name = "WorkerAdapterError";
  public readonly world: string;
  public readonly detail: string;
  public readonly originName: string;

  public constructor(world: string, detail: string, originName = "Error") {
    super(`WorkerAdapterError(${world}): ${detail}`);
    this.world = world;
    this.detail = detail;
    this.originName = originName;
  }
}

/**
 * Options `createWorkerProxy` accepts. `worker` is the underlying
 * `Worker`-like transport; `world` is the fully-qualified WIT world
 * the extension implements (surfaced on the returned adapter's
 * `world` field so downstream registry code can key on it).
 * `interfaceId` is optional — if omitted, the proxy sets
 * `adapter.interfaceId` to `world`, on the assumption the caller
 * will overwrite via the loader (which HAS the descriptor lookup).
 * `idGenerator` is a test seam so the request-id sequence is
 * deterministic under the vitest suite.
 */
export interface CreateWorkerProxyOptions {
  readonly worker: WorkerLike;
  readonly world: string;
  readonly interfaceId?: string;
  readonly idGenerator?: () => string;
  /**
   * D-019 cross-worker capability granting (shipped 2026-08-07).
   * Map of `interface-id → HostAdapter` the parent grants to the
   * worker. When the worker's dispatcher invokes a granted
   * capability, it posts a `WorkerReverseRequest` here; the proxy
   * routes to the adapter registered at `capabilities.get(request.
   * interface)` and posts back a correlated `WorkerReverseResponse`.
   *
   * Absent / empty means the worker gets no capability surface.
   * The Phase-2 harness path continues to work without this option
   * (backwards-compatible default).
   */
  readonly capabilities?: ReadonlyMap<string, HostAdapter>;
}

/**
 * A parent-side handle for a worker-hosted host component. Extends
 * `HostAdapter` with a `dispose()` method that detaches the
 * proxy's message listener, terminates the underlying worker (if
 * `worker.terminate` is defined), and rejects every pending
 * request with a `WorkerAdapterError`. Callers that hold the
 * proxy typically call `dispose()` at shutdown.
 */
export interface WorkerProxy extends HostAdapter {
  dispose(): void;
}

interface Pending {
  readonly method: string;
  readonly resolve: (value: unknown) => void;
  readonly reject: (reason: unknown) => void;
}

/**
 * Construct a `WorkerProxy` around `options.worker`. The returned
 * proxy exposes `world`, `interfaceId`, a `methods` map, and an
 * `invoke(method, args)` that returns a promise. Every invocation
 * posts a `WorkerRequest` frame and parks a resolver on the pending
 * table keyed by request id; the message listener drains the table
 * as `WorkerResponse` frames arrive.
 *
 * The `methods` map is populated lazily via a `Proxy` — the parent
 * doesn't know the worker's world descriptor concretely, and asking
 * would require a synchronous round-trip. Any string property
 * access on `.methods` returns a function that forwards to
 * `.invoke(name, args)` — the WORKER's `createHostAdapter` call is
 * the layer that rejects an unknown method name.
 */
export function createWorkerProxy(
  options: CreateWorkerProxyOptions,
): WorkerProxy {
  const { worker, world } = options;
  const interfaceId = options.interfaceId ?? world;
  const nextId = options.idGenerator ?? defaultIdGenerator();

  const pending = new Map<string, Pending>();
  const capabilities = options.capabilities;
  let disposed = false;

  const listener = (event: MessageEvent): void => {
    const data = event.data;
    // Reverse-invoke request FIRST — a granted capability call
    // arriving from the worker. The kinds are disjoint from
    // `WorkerResponse`, so a reply frame will not match this
    // branch, and vice versa.
    if (isWorkerReverseRequest(data)) {
      handleReverseInvoke(data.id, data.interface, data.method, data.args);
      return;
    }
    if (!isWorkerResponse(data)) return;
    const entry = pending.get(data.id);
    if (entry === undefined) {
      // Response for an unknown id — either a duplicate reply or a
      // reply for a request whose proxy was disposed. Drop it; the
      // pending table is authoritative.
      return;
    }
    pending.delete(data.id);
    if (data.kind === OK_KIND) {
      entry.resolve(data.value);
    } else {
      entry.reject(
        new WorkerAdapterError(
          world,
          `worker method ${entry.method} failed: ${data.message}`,
          data.name,
        ),
      );
    }
  };
  worker.addEventListener("message", listener);

  const handleReverseInvoke = (
    id: string,
    interfaceId: string,
    method: string,
    args: readonly unknown[],
  ): void => {
    const adapter = capabilities?.get(interfaceId);
    if (adapter === undefined) {
      // The worker asked to invoke a capability we never granted.
      // Reply with a targeted error so the extension can surface
      // the misconfiguration (probably a manifest / grant mismatch)
      // rather than hanging on the timeout.
      const reply: WorkerReverseResponse = {
        id,
        kind: ERROR_PARENT_KIND,
        message: `no capability granted for interface ${interfaceId}`,
        name: "WorkerAdapterError",
      };
      postSafely(reply);
      return;
    }
    // Dispatch the capability call through the granted adapter.
    // Sync throws + async rejections funnel through the same reply
    // path, mirroring the parent-invokes-worker dispatcher's
    // discipline. The reply is posted regardless of the adapter's
    // return type — void-returning adapters produce `value:
    // undefined` frames.
    Promise.resolve()
      .then(() => adapter.invoke(method, args))
      .then(
        (value): void => {
          const reply: WorkerReverseResponse = {
            id,
            kind: OK_PARENT_KIND,
            value,
          };
          postSafely(reply);
        },
        (err: unknown): void => {
          const message =
            err instanceof Error
              ? err.message
              : typeof err === "string"
                ? err
                : `unknown error: ${String(err)}`;
          const name = err instanceof Error ? err.name : "Error";
          const reply: WorkerReverseResponse = {
            id,
            kind: ERROR_PARENT_KIND,
            message,
            name,
          };
          postSafely(reply);
        },
      );
  };

  // Robust postMessage — a structured-clone failure or a
  // terminated worker throws synchronously; the reverse-invoke
  // reply path swallows the throw so a mis-serializable capability
  // return value does not tear the proxy down entirely. The
  // extension side will time out on the missing reply, which is a
  // more locally-observable failure than a broken proxy listener.
  const postSafely = (reply: WorkerReverseResponse): void => {
    if (disposed) return;
    try {
      worker.postMessage(reply);
    } catch {
      // Best-effort — the failure will surface on the worker side
      // as a reverse-invoke timeout.
    }
  };

  const invoke = (method: string, args: readonly unknown[]): unknown => {
    if (disposed) {
      return Promise.reject(
        new WorkerAdapterError(
          world,
          `invoke(${method}): worker proxy has been disposed`,
        ),
      );
    }
    const id = nextId();
    const promise = new Promise<unknown>((resolve, reject) => {
      pending.set(id, { method, resolve, reject });
    });
    const request: WorkerRequest = {
      id,
      kind: INVOKE_KIND,
      method,
      args: [...args],
    };
    try {
      worker.postMessage(request);
    } catch (err) {
      pending.delete(id);
      const detail =
        err instanceof Error ? err.message : `postMessage threw ${String(err)}`;
      return Promise.reject(new WorkerAdapterError(world, detail));
    }
    return promise;
  };

  // Lazy method proxy — any string access returns a forwarder to
  // `invoke`. Keeps the worker-side WIT descriptor as the authority
  // on method names; the parent does not need its own copy.
  const methods = new Proxy<Record<string, (...args: unknown[]) => unknown>>(
    {},
    {
      get(_target, prop): (...args: unknown[]) => unknown {
        if (typeof prop !== "string") {
          throw new WorkerAdapterError(
            world,
            `method access: expected string property, got ${String(prop)}`,
          );
        }
        return (...args: unknown[]) => invoke(prop, args);
      },
    },
  );

  const dispose = (): void => {
    if (disposed) return;
    disposed = true;
    worker.removeEventListener("message", listener);
    for (const [id, entry] of pending) {
      entry.reject(
        new WorkerAdapterError(
          world,
          `invoke(${entry.method}): worker disposed while request ${id} was in flight`,
        ),
      );
    }
    pending.clear();
    if (typeof worker.terminate === "function") {
      try {
        worker.terminate();
      } catch {
        // A terminate that throws (test-injected worker with a
        // no-op terminate that rejects) shouldn't mask the primary
        // dispose intent; the listener + pending table have already
        // been cleaned up.
      }
    }
  };

  return Object.freeze({
    world,
    interfaceId,
    methods,
    invoke,
    dispose,
  });
}

/**
 * Default request-id generator. Produces a monotonically-increasing
 * `wp-<counter>` string per proxy instance. The counter is
 * per-generator (per-proxy), so ids across different proxies can
 * collide, but the pending table is per-proxy too, so a collision
 * would still not misroute a reply.
 */
function defaultIdGenerator(): () => string {
  let n = 0;
  return () => {
    n += 1;
    return `wp-${n}`;
  };
}
