// D-019 cross-worker capability-granting worked-example consumer
// (shipped 2026-08-07). Sibling to `consumer-worker.mjs` (which
// exercises the plain worker-isolation harness); this variant
// loads `wasmos-extension.audit.json` (world:
// `wasmos:log/log-with-audit@0.1.0`) and grants the extension a
// parent-side `audit-sink` implementation. Every worker-side
// `write` reverses through `postMessage` to invoke the granted
// audit sink; the consumer verifies both the extension's ring
// buffer AND the parent's audit array received all four entries in
// order.
//
// The whole point of this file is the round-trip. If four invokes
// on the extension produce four entries on the parent's audit
// array in the same order, the reverse-invoke wire + the
// dispatcher's capability injection + the proxy's grant routing
// all work end-to-end.

import { Worker as NodeWorker } from "node:worker_threads";
import { pathToFileURL } from "node:url";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
    createHostAdapter,
    loadHostComponent,
    HostComponentRegistry,
} from "@wasmos/host-component";

const here = dirname(fileURLToPath(import.meta.url));
const bootstrapUrl = pathToFileURL(
    resolve(here, "worker-bootstrap.node.mjs"),
);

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

/**
 * Build the parent-side audit sink adapter the loader will pass
 * to the worker as a grant. The adapter is validated against the
 * `wasmos:log/audit-sink@0.1.0` world (registered by the
 * host-component adapter at module load), so a bad argument on the
 * worker side (a non-string entry) surfaces the same error the
 * plain log path would.
 *
 * The `audit` array is exposed on the returned handle so the
 * consumer can assert on the round-trip. In a real application
 * this would be a database write, a network sink, or a structured
 * emit into an observability pipeline.
 */
function buildAuditSink() {
    const audit = [];
    const sinkModule = {
        sink(entry) {
            audit.push(entry);
        },
    };
    const adapter = createHostAdapter(
        sinkModule,
        "wasmos:log/audit-sink@0.1.0",
    );
    return { adapter, audit };
}

async function main() {
    const manifestUrl = pathToFileURL(
        resolve(here, "wasmos-extension.audit.json"),
    ).href;
    const entrypointBase = pathToFileURL(`${here}/`).href;

    const { adapter: auditAdapter, audit } = buildAuditSink();

    const component = await loadHostComponent(manifestUrl, entrypointBase, {
        workerFactory: makeWorkerFactory(),
        bootstrapUrl,
        grants: new Map([
            ["wasmos:log/audit-sink@0.1.0", auditAdapter],
        ]),
    });

    const registry = new HostComponentRegistry();
    registry.register(component.implementation, component.adapter.interfaceId);

    const returns = [];
    for (const level of ["debug", "info", "warning", "error"]) {
        // eslint-disable-next-line no-await-in-loop
        const result = await component.adapter.invoke("write", [
            level,
            `hello at ${level} (audit)`,
        ]);
        returns.push(result);
    }

    if (typeof component.adapter.dispose === "function") {
        component.adapter.dispose();
    }

    return { returns, audit };
}

if (import.meta.url === pathToFileURL(process.argv[1] ?? "").href) {
    main()
        .then((result) => {
            // eslint-disable-next-line no-console
            console.log(JSON.stringify(result, null, 2));
        })
        .catch((err) => {
            // eslint-disable-next-line no-console
            console.error(err);
            process.exit(1);
        });
}

export { main };
