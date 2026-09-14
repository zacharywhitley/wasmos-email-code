// Node worker-thread bootstrap for the js-host-log worker-mode
// worked example. A real browser deployment uses
// `@wasmos/host-component/worker/bootstrap` as the Worker's initial
// module (via `new Worker(bootstrapUrl, { type: 'module' })`); Node's
// `worker_threads` uses `parentPort` in place of the DOM's `self`
// global, so this file adapts parentPort into the `WorkerSelfLike`
// shape `installBootstrap` expects and then hands off.
//
// Kept out of the host-component library so the library itself
// stays browser-native — Node's `worker_threads` dependency lives
// at the example / adapter boundary, not inside the runtime.

import { parentPort } from "node:worker_threads";
import { installBootstrap } from "@wasmos/host-component/worker/bootstrap";

if (parentPort === null) {
    throw new Error(
        "worker-bootstrap.node.mjs must be run as a Node worker_threads Worker",
    );
}

// Wrapping: Node's MessagePort speaks EventEmitter (`.on('message',
// data)`); the host-component bootstrap expects the DOM EventTarget
// shape (`.addEventListener('message', ev => ev.data)`). A
// WeakMap-keyed wrapper preserves handler identity so
// `removeEventListener` can undo the right `.on` registration.
const wrapped = new WeakMap();
const selfLike = {
    postMessage(data) {
        parentPort.postMessage(data);
    },
    addEventListener(type, handler) {
        const wrap = (data) => handler({ data });
        wrapped.set(handler, wrap);
        parentPort.on(type, wrap);
    },
    removeEventListener(type, handler) {
        const wrap = wrapped.get(handler);
        if (wrap !== undefined) {
            parentPort.off(type, wrap);
        }
    },
};

await installBootstrap(selfLike);
