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
import {
  ERROR_KIND,
  isWorkerRequest,
  OK_KIND,
  type WorkerResponse,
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
 */
export interface DispatcherOptions {
  readonly entrypoint: string;
  readonly world: string;
  readonly self?: WorkerSelfLike;
  readonly loadModule?: (entrypoint: string) => Promise<object>;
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

  const module = await loadModule(entrypoint);
  const adapter = createHostAdapter(module, world);

  const listener = (event: MessageEvent): void => {
    const data = event.data;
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

  let disposed = false;
  return Object.freeze({
    dispose(): void {
      if (disposed) return;
      disposed = true;
      selfLike.removeEventListener("message", listener);
    },
  });
}
