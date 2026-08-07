// D-019 Phase-2 worker bootstrap wrapper.
//
// A tiny ES module the parent instantiates its Worker with. Two
// jobs, in order:
//
// 1. On load, post `{ kind: 'ready' }` on `self`. The parent waits
//    for this signal before sending the sibling `WorkerBootstrap`
//    frame — the "worker is alive, tell me what to run" transition.
// 2. On the first inbound `WorkerBootstrap` frame, call
//    `runWorkerDispatcher({ entrypoint, world })` to bring the
//    dispatcher up. Detach the bootstrap listener afterwards so the
//    dispatcher's listener owns the channel from that point on.
//
// The module is kept minimal — no imports beyond the sibling
// dispatcher + envelope modules — so a downstream bundler can
// inline it via a `Blob(new URL('worker-bootstrap.js'))` pattern
// without dragging the rest of the runtime library into the
// worker's initial bytes.

import { runWorkerDispatcher, type WorkerSelfLike } from "./dispatcher.js";
import {
  ERROR_KIND,
  HANDSHAKE_KIND,
  isWorkerBootstrap,
  type WorkerResponse,
} from "./envelope.js";

/**
 * Wire the bootstrap handshake against `selfLike`. Exposed so a
 * downstream harness (a browser-side `Blob` bootstrap wrapper, a
 * Node-side test rig, a `parentPort`-based Node worker) can start
 * the flow without depending on the module-scope `self` reference —
 * some hosts do not expose the DOM-shaped `self` global.
 *
 * Returns a promise that resolves when the dispatcher has been
 * booted (or rejects if the bootstrap message arrives with an
 * unloadable entrypoint or an incompatible world). Callers that
 * simply want to launch and forget can ignore the return value; the
 * failure path additionally posts a `WorkerResponse` error frame
 * with `id: 'bootstrap'` so the parent can surface the failure
 * without polling for a timeout.
 */
export function installBootstrap(
  selfLike: WorkerSelfLike = globalThis as unknown as WorkerSelfLike,
): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    const listener = (event: MessageEvent): void => {
      const data = event.data;
      if (!isWorkerBootstrap(data)) return;
      selfLike.removeEventListener("message", listener);
      // Forward the bootstrap's `capabilities` list — the D-019
      // cross-worker capability-granting descriptors the parent
      // wants the dispatcher to expose to the extension. Absent
      // when the parent didn't pass a `grants` option; in that
      // case the dispatcher builds an empty capability surface.
      runWorkerDispatcher({
        entrypoint: data.entrypoint,
        world: data.world,
        self: selfLike,
        ...(data.capabilities !== undefined
          ? { capabilities: data.capabilities }
          : {}),
      }).then(
        () => resolve(),
        (err: unknown) => {
          const message =
            err instanceof Error
              ? err.message
              : typeof err === "string"
                ? err
                : `unknown bootstrap error: ${String(err)}`;
          const name = err instanceof Error ? err.name : "Error";
          const reply: WorkerResponse = {
            id: "bootstrap",
            kind: ERROR_KIND,
            message,
            name,
          };
          selfLike.postMessage(reply);
          reject(err instanceof Error ? err : new Error(message));
        },
      );
    };
    selfLike.addEventListener("message", listener);
    // Announce the worker is alive AFTER the listener is attached
    // so a fast-firing parent that posts `bootstrap` the moment it
    // sees `ready` cannot race the listener registration.
    selfLike.postMessage({ kind: HANDSHAKE_KIND });
  });
}
