// D-019 Phase-2 worker-mode worked example consumer.
//
// Parallel to `consumer.mjs`, but loads `wasmos-extension.worker.json`
// (isolation: "worker") through `@wasmos/host-component`'s loader.
// The loader spawns a `Worker`, waits for the bootstrap handshake,
// sends the entrypoint + world, and returns a `HostComponent`
// whose adapter proxies every `invoke` across `postMessage`.
//
// Node doesn't expose the DOM `Worker` global, so we supply a
// `workerFactory` that wraps `node:worker_threads`'s `Worker` into
// the `WorkerLike` shape the loader consumes. The bootstrap module
// is `worker-bootstrap.node.mjs`, a tiny Node-side sibling of the
// browser bootstrap that adapts `parentPort` into the DOM
// EventTarget shape `installBootstrap` expects. A browser deployment
// would drop both the factory and the Node bootstrap: `new Worker(
// bootstrapUrl, { type: 'module' })` against the shipped
// `@wasmos/host-component/dist/worker/bootstrap.js` handles it.

import { Worker as NodeWorker } from "node:worker_threads";
import { pathToFileURL } from "node:url";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
    loadHostComponent,
    HostComponentRegistry,
} from "@wasmos/host-component";

// The extension module is shared with the trusted-realm consumer —
// same 30-line `extension.mjs` that Phase-1 uses. What changes is
// the manifest (`isolation: "worker"`) and the loader path: the
// module now runs INSIDE a Node worker thread, and the parent talks
// to it only through the `postMessage` boundary. There is no
// `impl.module` reference on the parent side (see
// `ComponentImplementation`'s `execution: "worker"` variant in
// `types.ts`).

const here = dirname(fileURLToPath(import.meta.url));
const bootstrapUrl = pathToFileURL(
    resolve(here, "worker-bootstrap.node.mjs"),
);

// Wrap `node:worker_threads` Worker into the WorkerLike shape the
// loader expects. Node's MessagePort is EventEmitter-shaped
// (`.on('message', data)`); we translate to the EventTarget shape
// (`.addEventListener('message', ev => ev.data)`) the browser uses.
function makeWorkerFactory() {
    return (url) => {
        const worker = new NodeWorker(url);
        const wrapped = new WeakMap();
        return {
            postMessage(data) {
                worker.postMessage(data);
            },
            addEventListener(type, handler) {
                const wrap = (data) => handler({ data });
                wrapped.set(handler, wrap);
                worker.on(type, wrap);
            },
            removeEventListener(type, handler) {
                const wrap = wrapped.get(handler);
                if (wrap !== undefined) worker.off(type, wrap);
            },
            terminate() {
                worker.terminate();
            },
        };
    };
}

async function main() {
    const manifestUrl = pathToFileURL(
        resolve(here, "wasmos-extension.worker.json"),
    ).href;
    const entrypointBase = pathToFileURL(`${here}/`).href;

    const component = await loadHostComponent(manifestUrl, entrypointBase, {
        workerFactory: makeWorkerFactory(),
        bootstrapUrl,
    });

    const registry = new HostComponentRegistry();
    registry.register(component.implementation, component.adapter.interfaceId);

    // Worker-mode `invoke` returns a Promise — every call crosses
    // the postMessage boundary and awaits the correlated reply.
    // Walk every severity level to prove the round-trip works at
    // each tag the WIT enum declares.
    const returns = [];
    for (const level of ["debug", "info", "warning", "error"]) {
        // The extension's `write` returns undefined (void); the
        // proxy resolves with that value. Capture it so a test can
        // assert on the return channel too.
        // eslint-disable-next-line no-await-in-loop
        const result = await component.adapter.invoke("write", [
            level,
            `hello at ${level} (worker)`,
        ]);
        returns.push(result);
    }

    // The implementation looked up through the registry carries
    // `execution: "worker"` — the parent MUST NOT reach into the
    // worker's realm for a module reference, because D-019's
    // sandbox framing is that the isolation boundary IS the wire.
    const impl = registry.lookup(component.adapter.interfaceId);
    if (impl?.kind !== "host") {
        throw new Error(
            `expected host implementation, got ${impl?.kind ?? "undefined"}`,
        );
    }
    if (impl.execution !== "worker") {
        throw new Error(
            `expected worker execution, got ${impl.execution}`,
        );
    }

    // Tear down the worker so the process can exit cleanly. In a
    // long-running app the proxy would be disposed at shutdown; the
    // example just runs to completion.
    if (typeof component.adapter.dispose === "function") {
        component.adapter.dispose();
    }

    return { returns, execution: impl.execution };
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
    main()
        .then((result) => {
            // eslint-disable-next-line no-console
            console.log(JSON.stringify(result));
        })
        .catch((err) => {
            // eslint-disable-next-line no-console
            console.error(err);
            process.exit(1);
        });
}

export { main };
